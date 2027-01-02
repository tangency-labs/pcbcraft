//! The session and command set behind PCBCraft.
//!
//! One rule shapes this crate: anything a person can do, an agent can do through the same command.
//! The editor and MCP server use the same catalog through [`Session::apply`].
//! [`Session::execute`] also includes an inspection result for existing callers.
//! The native codec snapshots authored data independently of editing history and transport.

#[cfg(test)]
mod allocation_tests;
pub mod altium_import;
pub mod annotation;
pub mod authoring;
pub mod board;
pub mod buses;
pub mod class_references;
pub mod clipboard;
pub mod clipboard_text;
pub mod command_api;
pub mod command_rank;
pub mod command_search;
mod created;
use created::Created;
pub mod decoupling;
pub mod design_rules;
pub mod directives;
pub mod easyeda_export;
pub mod easyeda_import;
pub mod edits;
pub mod erc;
pub mod error_codes;
mod glob;
pub mod hierarchy;
pub mod id_entropy;
#[cfg(test)]
mod identity_tests;
mod import_report;
pub mod inspection_page;
pub mod instances;
pub mod kicad_import;
pub mod library;
pub mod library_graphics;
mod limits;
mod named_catalog;
pub mod net_classes;
pub mod net_labels;
pub mod netlist;
pub mod nets;
pub mod no_connect;
pub mod package_completion;
pub mod page_references;
pub mod parameters;
pub mod part_authoring;
pub mod part_groups;
pub mod part_instances;
pub mod persistence;
pub mod phase_timing;
pub mod pin_functions;
#[cfg(feature = "plugin-host")]
pub mod plugin_host;
pub mod project_merge;
pub mod query;
pub mod recovery_journal;
pub mod review_comments;
pub mod rule_set;
pub mod schematic;
pub mod schematic_pdf;
pub mod selection;
mod session_scope;
pub mod sheet_graphics;
pub mod sheet_split;
pub mod sheet_text;
pub mod sheets;
pub mod simulation_setup;
pub mod supply_fixtures;
pub mod version_restore;
pub mod wire;
pub use board::assembly::EXPORT_ASSEMBLY;
pub use board::assembly::bom::{
    BOM, EXPORT_BOM,
    check::{CHECK_BOM, Report as BomReport},
    compare::{COMPARE_BOM, Comparison as BomComparison},
};
pub use board::assembly::matrix::EXPORT_VARIANT_MATRIX;
pub use board::assembly::variants::{
    CREATE_VARIANT, DELETE_VARIANT, INSPECT_VARIANTS, RENAME_VARIANT, SET_VARIANT_OVERRIDES, SET_VARIANT_POPULATION, SET_VARIANT_SUBSTITUTION,
};
pub use board::assembly_profile::{ADOPT_ASSEMBLY_PROFILE, PREVIEW_ASSEMBLY_PROFILE, SET_ASSEMBLY_PROFILE};
pub use board::drawing::{ADD_DRAWING, DELETE_DRAWING, EDIT_OUTLINE_CORNERS, SET_DRAWING, SET_OUTLINE_DIMENSION, SET_OUTLINE_FROM_DRAWINGS};
pub use board::drc::CHECK_DESIGN;
pub use board::fabrication::{EXPORT_FABRICATION, INSPECT_PAD_OPENINGS};
pub use board::fill::{REFILL_ZONES, UNFILL_ZONES};
pub use board::height::CHECK_HEIGHTS;
pub use board::orientation::CHECK_ASSEMBLY;
pub use board::origin::{CHECK_OUTPUT_ORIGINS, SET_PLACEMENT_ORIGIN};
pub use board::output_recipe::SET_OUTPUT_RECIPE;
pub use board::rules::SET_RULES;
pub use board::stitch::{FENCE_ROUTE, REMOVE_STITCH_GROUP, SET_VIA_STITCH_GROUP, STITCH_ZONES};
pub use board::test_point_report::{EXPORT_TEST_POINT_PLOT, EXPORT_TEST_POINTS};
pub use board::test_points::{SET_TEST_POINT, choose::CHOOSE_TEST_POINTS};
pub use board::track::{
    ADD_TRACKS, ADD_VIA, ADD_VIA_ARRAY, DELETE_TRACKS, ESCAPE_PADS, FANOUT_PADS, GLOSS_TRACKS, MERGE_TRACKS, MOVE_TRACKS, PROPOSE_PARALLEL_RUN_FIX,
    REPLACE_TRACK_PATH, RESHAPE_TRACKS, RETRACE_TRACKS, ROUTE_BUNDLE, ROUTE_PAIR, SET_COPPER_LOCKED, SET_PROPERTY, SET_TRACK_WIDTH, SET_VIA_SIZE,
    SET_VIA_SPAN, STRAIGHTEN_TRACKS, TUNE_PAIR_LENGTH, TUNE_TRACK_LENGTH, UNROUTE_CONNECTION, UNROUTE_PART, WIDEN_NECKS,
};
pub use board::via_nets::SET_VIA_NET;
pub use board::via_protection::SET_VIA_PROTECTION;
pub use session_scope::{SessionScope, is_read_command};

use board::{Board, FOOTPRINT_DEFINITION, Footprint, Pad};

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use schematic::{
    MAX_CENTER_NM, MAX_SYMBOLS, PartInstance, Point, SymbolDefinition, SymbolPlacement, Terminal, Wire, WireEndpoint,
    wiring::{Connectivity, MAX_WIRES},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Undo steps kept. The oldest is dropped past this.
const MAX_HISTORY: usize = 1000;
/// Part-group membership bytes (index entries and UUID set payload) that Undo may keep beyond
/// what the current state shares. A dense rebind can allocate 16 MiB of sets in one step, so
/// the step count alone does not bound retained memory; the oldest steps are dropped past this.
const MAX_HISTORY_MEMBERSHIP_BYTES: usize = 256 << 20;

#[cfg(test)]
thread_local! {
    /// A smaller membership budget for history tests on this thread.
    static HISTORY_MEMBERSHIP_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The membership byte budget for Undo.
#[cfg(not(test))]
fn history_membership_budget() -> usize {
    MAX_HISTORY_MEMBERSHIP_BYTES
}

/// The membership byte budget for Undo, reduced only in tests that exercise eviction.
#[cfg(test)]
fn history_membership_budget() -> usize {
    HISTORY_MEMBERSHIP_BUDGET.get().unwrap_or(MAX_HISTORY_MEMBERSHIP_BYTES)
}
const MAX_REFERENCE_NUMBER: usize = 1_000_000;
const MAX_OBJECT_ID: u64 = i64::MAX as u64;
/// Longest project name, in characters.
const MAX_NAME: usize = 200;
const NET_NAME: Param =
    Param { name: "name", kind: ParamKind::Text, required: true, summary: "Case-sensitive electrical net name (1–200 characters)." };
const REFERENCE_INTENT: Param = Param {
    name: "reference_intent",
    required: false,
    summary: "Board-local plane defaults and signal reference profiles. Omitted preserves intent; empty object clears it.",
    kind: ParamKind::ReferenceIntent,
};
const REVIEW_REFERENCE_BINDINGS: Param = Param {
    name: "review_reference_bindings",
    required: false,
    summary: "Explicitly reaffirm only these existing reference bindings after reviewing their current net branches",
    kind: ParamKind::ReviewReferenceBindings,
};
const REFERENCE_SIDES: Param = Param {
    name: "references",
    required: false,
    summary: "Chosen above/below copper layer and net pairs for this check only; mutually exclusive with profile",
    kind: ParamKind::ReferenceSides,
};

const NET_STYLE: Param = Param {
    name: "style",
    kind: ParamKind::NetLabelStyle,
    required: true,
    summary: "Local sheet label, global text label, or a sheet-local bus label such as D[0..7] naming members D0 to D7; power symbols use schematic.place_symbol.",
};
const PASTE_STYLE: Param = Param {
    name: "style",
    kind: ParamKind::PasteLabelStyle,
    required: true,
    summary: "Local sheet label or global text label for every pasted line.",
};
const NET_OBJECT: Param = Param { name: "id", kind: ParamKind::NetLabelId, required: true, summary: "Stable label ID from inspection." };
const TEXT_OBJECT: Param = Param { name: "id", kind: ParamKind::SheetTextId, required: true, summary: "Stable text ID from inspection." };
const GRAPHIC_OBJECT: Param = Param { name: "id", kind: ParamKind::SheetGraphicId, required: true, summary: "Stable drawing ID from inspection." };
const GRAPHIC_SHAPE: Param = Param {
    name: "shape",
    kind: ParamKind::GraphicShape,
    required: true,
    summary: "A line through 2 to 64 points, {\"kind\":\"line\",\"points\":[...]}, or a rectangle by two opposite corners, {\"kind\":\"rectangle\",\"start\":...,\"end\":...}. Zero-length segments and rectangles without width or height are refused.",
};
const GRAPHIC_EDIT_SHAPE: Param = Param { required: false, ..GRAPHIC_SHAPE };
const GRAPHIC_STROKE: Param = Param {
    name: "stroke_width_nm",
    kind: ParamKind::GraphicStroke,
    required: false,
    summary: "Line width from 0.01 to 2 mm; default 0.1524 mm, or the current one when editing.",
};
const GRAPHIC_STYLE: Param = Param {
    name: "style",
    kind: ParamKind::LineStyle,
    required: false,
    summary: "Line style: solid, dashed or dotted; default solid, or the current one when editing.",
};
const TEXT_BODY: Param = Param {
    name: "text",
    kind: ParamKind::Text,
    required: true,
    summary: "1–2048 characters in up to 64 lines of up to 128 characters, split by \\n (\\r\\n is read as \\n); blank lines at either end are dropped; no other control characters.",
};
const TEXT_ROTATION: Param = Param {
    name: "rotation",
    kind: ParamKind::Rotation,
    required: false,
    summary: "Counterclockwise quarter-turn orientation; default 0, or the current one when editing.",
};
const TEXT_HEIGHT: Param = Param {
    name: "height_nm",
    kind: ParamKind::TextHeight,
    required: false,
    summary: "Letter height from 0.1 to 10 mm; default 1.27 mm, or the current one when editing.",
};
const TEXT_ALIGN: Param = Param {
    name: "align",
    kind: ParamKind::TextAlign,
    required: false,
    summary: "Which end of the line sits on the anchor: start, middle or end; default start, or the current one when editing.",
};
const NET_ROTATION: Param =
    Param { name: "rotation", kind: ParamKind::Rotation, required: false, summary: "Counterclockwise quarter-turn orientation, default 0." };

/// The name `project.new` gives a project when none is supplied. A desktop project still bearing
/// it takes its folder or archive name when first saved (see [`Session::adopt_saved_name`]).
pub const UNTITLED: &str = "Untitled";

/// Whether `value` lists bounded per-model storage choices: exact model references, each with
/// link, embed or null.
fn valid_model_choices(value: &Value) -> bool {
    value.as_array().is_some_and(|choices| {
        (1..=part_instances::model_storage::MAX_MODEL_CHOICES).contains(&choices.len())
            && choices.iter().all(|choice| {
                choice.as_object().is_some_and(|fields| fields.len() == 2 && fields.contains_key("mode"))
                    && serde_json::from_value::<library::parts::Reference>(choice["model"].clone())
                        .is_ok_and(|reference| reference.validate().is_ok())
                    && (choice["mode"].is_null() || matches!(choice["mode"].as_str(), Some("link" | "embed")))
            })
    })
}

#[derive(Clone, Copy, Debug)]
enum ParamKind {
    ReferenceSides,
    ReferenceIntent,
    ReferenceProfileId,
    ReviewReferenceBindings,
    ReferenceCopperMethod,
    /// Where `pcb.place_near_pad` puts the part relative to its anchor.
    PlacementDirection,
    Relation(board::relations::commands::Parameter),
    /// A `pcb.import_artwork` parameter with its own bounds.
    Artwork(board::artwork_import::Parameter),
    PartTerminal,
    /// A bounded list of pin or wire-end no-connect targets for one bulk edit.
    NoConnectTargets,
    LogicalPartTerminal,
    PinFunction,
    /// Decoupling ties to add or replace.
    DecouplingTies,
    /// A longest decoupling distance, or null for none.
    DecouplingLimit,
    /// The project's whole list of voltage rating rules.
    RatingRules,
    /// The identity of one ERC finding.
    ErcFinding,
    Flag,
    /// A terminal, named label or hierarchical port, excluding junction/geometry anchors.
    NetTarget,
    /// A persistent registry UUID, distinct from a revision-scoped graph row.
    NetId,
    ExternalText,
    /// A netlist document's text, bounded before it is parsed.
    NetlistText,
    /// Two to eight comparison inputs, each `"open"` or `{"netlist": text}`.
    NetlistInputs,
    /// `summary` or `full`.
    NetlistReport,
    /// Declared `{reference, twin}` pin pairs for a two-input mirrored-twin comparison.
    NetlistPinMap,
    /// The text of a BOM file saved earlier.
    BomText,
    /// BOM columns that every part must fill.
    BomFieldNames,
    /// A level for any of the BOM check's rules.
    BomSeverities,
    /// A KiCad schematic file's text, bounded so every transport can carry it.
    KicadSchematicText,
    /// An EasyEDA board row database's text, bounded so every transport can carry it.
    EasyedaBoardText,
    /// An EasyEDA `.epro2` project archive as base64, bounded like the row database text.
    EasyedaArchive,
    AltiumSchematicText,
    /// An IPC-2581 XML document, bounded before it is parsed.
    Ipc2581Xml,
    /// A caller-supplied UTC timestamp in `YYYY-MM-DDTHH:MM:SSZ` format.
    UtcTimestamp,
    /// A bounded IPC-2581 stackup selector name.
    StackupName,
    ClipboardUnits,
    BoardSelection,
    SchematicPasteTargets,
    ClipboardLayers,
    ClipboardText,
    ClipboardHierarchyObjects,
    ReferencePolicy,
    /// Severities for configurable ERC finding rules.
    ErcSeverities,
    CreateBoard,
    PartMetadata,
    SimulationSource,
    SimulationSetup,
    /// A review comment by UUID.
    CommentId,
    /// What a review comment or reply says.
    CommentText,
    /// The name shown with a review comment or reply.
    CommentAuthor,
    /// The object a review comment follows.
    CommentObject,
    /// Bulk component edit rows, one per `component-N`.
    PartFieldEdits,
    /// Reviewed footprint revision updates for `pcb.apply_footprint_revisions`.
    FootprintRevisionUpdates,
    OptionalNativeId,
    NativeReference,
    PartRequirements,
    /// Typed requirements whose quantities must name their unit.
    CompareRequirements,
    /// Exactly two part or manufacturer-part item keys to compare.
    CompareCandidates,
    /// Distinct category field IDs a compared value must be present for.
    CompareFields,
    UnconnectedPads,
    FieldLayouts,
    ReferenceText,
    /// Reference text settings to set on several footprints.
    ReferenceSettings,
    /// Reference text settings to return to their inherited values on several footprints.
    ReferenceResets,
    TextLayout,
    NetLabelStyle,
    PasteLabelStyle,
    NetLabelId,
    /// A free text note on the addressed sheet, `text-N`.
    SheetTextId,
    /// A bus polyline on the addressed sheet, `bus-N`.
    BusId,
    /// A bus entry on the addressed sheet, `bus-entry-N`.
    BusEntryId,
    /// A bus polyline's points: 2 to [`buses::MAX_POINTS`] bounded points.
    BusPoints,
    /// Which way a bus entry leaves its bus.
    BusEntryDirection,
    /// Letter height of a free text note, in nanometres.
    TextHeight,
    /// Which part of a free text line sits on its anchor.
    TextAlign,
    /// A standalone drawing on the addressed sheet, `graphic-N`.
    SheetGraphicId,
    /// A drawing's line or rectangle geometry.
    GraphicShape,
    /// A drawing's line width, in nanometres.
    GraphicStroke,
    /// Solid, dashed or dotted.
    LineStyle,
    LibrarySource,
    LibraryDocuments,
    CheckDocuments,
    /// Project interpretation of an exact lifecycle scheme revision.
    LifecyclePolicy,
    AuthoringItem,
    PinRemaps,
    RemapBaseRevision,
    PartDraft,
    /// A complete `pcbcraft-category/1` record submitted for publication.
    CategoryDraft,
    ProjectLibraryDraft,
    /// The lifecycle stage whose library check rules run.
    CheckStage,
    /// Library check severities keyed by rule ID.
    CheckSeverities,
    /// Paste coverage band, stencil thickness, area-ratio floor and explicit exposed pads.
    CheckPaste,
    LibraryQuery,
    LibraryKind,
    LibraryQuantity,
    LibraryDigest,
    DefinitionRevision,
    AutoHeal,
    /// Whether touching pins connect; true when omitted.
    ConnectPins,
    Disconnect,
    KeepConnected,
    /// Optional boolean: keep wires attached to deleted symbols, ending at the former pins.
    KeepWires,
    /// Include passive-only nets in this ERC run.
    StrictErc,
    Junctions,
    Name,
    /// Free text for a symbol's reference or value. Its length and characters are checked by the command.
    Text,
    /// Whole-name `*`/`?` glob pattern: 1–200 characters without control characters.
    GlobPattern,
    /// Optional part-field name: 1–64 trimmed characters without control characters.
    PartFieldName,
    SymbolDefinition,
    SymbolId,
    FootprintDefinition,
    FootprintMapping,
    FootprintId,
    FootprintIds,
    BlockFootprintIds,
    CircleFootprintIds,
    PartIds,
    BoardUpdateChangeIds,
    RemovalLimit,
    ResolveExistingFootprints,
    BoardRotation,
    PadNumber,
    PadAddress,
    /// A pad address that can name one land among several with the same number.
    LandAddress,
    /// Pads to fan out, each a footprint ID and a pad number.
    FanoutPads,
    /// Ordered, distinct pad addresses for signal escape.
    EscapePads,
    /// Which way a fan-out via may leave its pad.
    FanoutDirection,
    /// Text to find on schematic sheets: one line, not empty.
    FindText,
    /// Text put in place of found text: one line, possibly empty.
    ReplacementText,
    /// Kinds of schematic text to search.
    TextKinds,
    /// Texts a replacement is limited to.
    TextAddresses,
    /// Pins of one symbol to label, each with an optional name.
    LabelPins,
    /// Local, global or hierarchical labels for `schematic.label_pins`.
    LabelPinStyle,
    /// Wire length between a pin and its label.
    LabelPinLength,
    /// Net names that select a footprint's pads for fan-out.
    FanoutNets,
    /// Net names that get test points, as many as a large selection of parts has.
    TestPointNets,
    /// How far past the minimum gap a fan-out via may move from its pad.
    FanoutReach,
    Coordinate,
    Displacement,
    Revision,
    /// Exact integer token or decimal string for clients using floating-point JSON numbers.
    JunctionRevision,
    Terminal,
    Rotation,
    MirrorAxis,
    WireAnchor,
    WireEndpoint,
    WireBends,
    WireId,
    JunctionId,
    /// A bounded point in nanometers.
    Point,
    /// A displacement between any two bounded points in nanometers.
    DisplacementPoint,
    Selection,
    /// A schematic selection for moves and transforms, whose lists all default to empty.
    TransformSelection,
    BoardSetup,
    SilkscreenSettings,
    ZoneOptions,
    /// Non-negative inward pullback from the Board Outline in nanometres (0..=100_000_000).
    OutlinePullback,
    /// Board Outline tie record (`{pullback_nm}`) or `null` to break the tie.
    OutlineTie,
    ZonePoints,
    /// A shape to cut from a zone: the simple-polygon rules of [`Self::ZonePoints`] without the
    /// zone minimum area, since the shape itself is never stored.
    ZoneMask,
    ZoneHoles,
    ZoneIds,
    /// One to 64 unique copper layer UUIDs of one zone.
    ZoneLayers,
    /// A board rectangle `{min, max}` of bounded points with min no greater than max.
    RegionBounds,
    /// Unique object kinds of a region inspection.
    RegionKinds,
    /// One track, arc or via UUID, or a placed footprint ID.
    MatchObject,
    /// A board pad, copper UUID or membership index.
    ConnectivityTarget,
    /// Unique properties two board objects can share.
    MatchProperties,
    /// Bus selector: `{name, sheet?}` or `{sheet, label}`.
    BusSelectionTarget,
    /// Unique item kinds of a schematic sheet inspection.
    SheetKinds,
    /// Zero-based record offset of a paged reply.
    PageOffset,
    /// Records per page of a paged reply.
    PageLimit,
    /// Places listed at one label by page references.
    PageReferenceLimit,
    /// How `schematic.export_pdf` colours the page.
    PrintStyle,
    /// Serialized byte budget of one page's records.
    PageBytes,
    /// A board box `{min_x_nm, min_y_nm, max_x_nm, max_y_nm}` that selects fill islands.
    FillRegion,
    /// The most fill boundary vertices one zone fill inspection returns.
    FillPointLimit,
    /// The most findings and net rows one route-quality report lists.
    RouteQualityLimit,
    /// 1 to [`board::drawing::MAX_ITEMS`] distinct non-nil drawing UUIDs.
    DrawingIds,
    /// A non-nil Board Outline layer UUID.
    OutlineLayerId,
    DrawingPoints,
    /// The 2 to [`board::zones::reshape::MAX_LINE_POINTS`] vertices of a zone's dividing line.
    SplitLine,
    DrawingArcs,
    BoardDrawingText,
    BoardDrawingCode,
    DrawingId,
    GlossScope,
    GlossStrength,
    /// Corner treatment style for closed outline editing (`chamfer`, `round` or its alias `fillet`).
    OutlineCornerStyle,
    /// Positive corner distance/size in integer nanometres.
    OutlineCornerSize,
    /// Optional non-empty list of unique 0-based corner vertex indices on a closed outline.
    OutlineCorners,
    /// Which dimension `pcb.set_outline_dimension` sets.
    OutlineDimension,
    /// Which end of a length dimension stays fixed.
    OutlineDimensionAnchor,
    /// A positive dimension length in integer nanometres, up to the board coordinate span.
    OutlineDimensionLength,
    /// One 0-based edge or vertex index on a closed outline.
    OutlineVertexIndex,
    CircularGuide,
    CircularRoutePrefix,
    TrackPath,
    /// The pads, vias or track ends a bundle route starts from or ends at, one per net.
    BundleJoints,
    /// Indices of entries in a bundle route's `starts`.
    BundleStartIndices,
    PreviousRoute,
    TrackWidth,
    TrackSegmentWidths,
    TrackId,
    TrackIds,
    RetraceIds,
    RetraceTargets,
    RetraceReview,
    RetraceWiden,
    RetraceScope,
    /// The property `pcb.set_property` changes.
    BoardProperty,
    /// The value `pcb.set_property` sets: nanometers or a boolean.
    BoardPropertyValue,
    /// Optional limit on the full selection, including objects already at the requested value.
    PropertyCap,
    LayerChanges,
    /// Centerline segments of a pair route that step sideways.
    SidewaysSteps,
    TrackEnds,
    ArcTracks,
    ArcIds,
    /// A corner arc's centerline radius in whole nanometres, from 1 to 100 mm.
    CornerRadius,
    /// A corner arc's centerline radius as a positive multiple of the track width, at most 100.
    CornerRadiusWidths,
    TeardropEdits,
    /// Matching-group members: net member objects; counts and duplicates are checked by the command.
    MatchingMembers,
    /// An optional matching-group reference member, or null.
    MatchingReference,
    /// One matching-group member object, net or path.
    MatchingMember,
    /// One matching-group pair member object.
    MatchingPairMember,
    /// A matching-group length tolerance; its sign and bound are checked by the command.
    MatchingTolerance,
    /// One finding of a design check report, passed back unchanged.
    Finding,
    /// An optional matching-group intra-pair skew limit, or null; its sign and bound are checked by the command.
    MatchingPairSkew,
    TrackReplacements,
    ViaMoves,
    /// Targets of a copied block layout: part pairs with an optional position and rotation.
    BlockLayoutTargets,
    BlockLayoutItems,
    AlignMode,
    /// Side of a tuned segment its meander bumps rise on.
    MeanderSide,
    /// How a tuned segment's meander bumps are chosen and placed.
    MeanderLayout,
    /// Where a differential pair's tracks converge between their pads and the coupled run.
    PairConverge,
    FootprintPitch,
    /// Radius of a circle footprints are arranged on.
    CircleRadius,
    /// Angle of the first place on the circle, in thousandths of a degree.
    CircleStart,
    /// Angle between two places on the circle, in thousandths of a degree.
    CircleStep,
    /// How footprints turn on the circle.
    CircleFacing,
    /// Which footprint takes which place on the circle.
    CircleOrder,
    /// Unique placed footprint IDs to repeat in a placement array.
    ArrayFootprintIds,
    /// Footprint array layout kind: grid or circular.
    FootprintArrayKind,
    /// Coordinate frame for footprint array references.
    ArrayCoordinateFrame,
    /// Row or column count of a grid footprint array.
    ArrayGridAxis,
    /// Signed nanometer step between grid array rows or columns.
    ArrayPitch,
    /// Grid corner held at the source footprint selection.
    ArrayGridAnchor,
    /// Total instance count of a circular footprint array.
    ArrayCircularCount,
    /// Unique symbol IDs on the addressed sheet, at least one.
    SymbolIds,
    /// The coordinate a symbol arrangement changes: x or y.
    SymbolAxis,
    /// Which coordinate `schematic.align_symbols` lines symbols up on.
    SymbolAlignAnchor,
    /// Which part of the row `schematic.distribute_symbols` keeps in place.
    SymbolDistributeAnchor,
    /// Positive spacing between symbol origins; the command requires a whole grid multiple.
    SymbolPitch,
    /// Distance from the first to the last symbol origin.
    SymbolSpan,
    /// Schematic snap spacing for arranging symbols, within the editor's grid range.
    SchematicGrid,
    BoardSide,
    HeightArea,
    InstalledHeights,
    RuleLength,
    HoleDrillMin,
    HoleDrillMax,
    /// Positive distance between the edges of two tracks.
    CopperGap,
    /// A design-check page start in the canonical finding order, from 0.
    FindingOffset,
    FindingSeverities,
    FindingKinds,
    FindingNets,
    /// Most findings one design-check page lists, from 1 to its listing cap.
    FindingLimit,
    /// An earlier design-check report's fingerprint, 32 lowercase hex digits.
    FindingFingerprint,
    /// An earlier design-check report's `next` cursor, passed back unchanged.
    FindingCursor,
    BoardRules,
    ImpedanceSelector,
    ImpedanceTopology,
    ImpedanceMode,
    ImpedanceSignalLayer,
    ImpedanceReferenceLayers,
    ImpedanceLength,
    ImpedanceTargetMilliohm,
    ImpedanceCrossSection,
    ImpedanceCoverHeight,
    ImpedanceCoverDk,
    HoleSpacing,
    SolderMask,
    ParallelRuns,
    /// Two scoped net targets identifying a pair of nets with a parallel-run violation.
    ParallelRunNets,
    PlacementOrigin,
    /// Distinct board layers for a DXF export; an empty list chooses none.
    DxfLayers,
    /// The drawing unit of a DXF export.
    DxfUnits,
    /// A complete fabrication profile document.
    FabricationProfile,
    /// A complete rule set document.
    RuleSet,
    /// A versioned rules and class memberships CSV document.
    RuleCsv,
    TestPointTarget,
    PlacedPadProperties,
    PhysicalPadId,
    TestPointPurpose,
    TestPointSides,
    /// Non-negative finite millimeter threshold for probe-access checks.
    NonNegativeMillimeters,
    /// Strictly positive finite number for probe-access density and cell sizing.
    PositiveNumber,
    /// One board face probed for test: top or bottom.
    TestPointFace,
    /// Test points wanted on each net.
    TestPointCount,
    /// A via protection name, or null to follow the board default.
    ViaProtection,
    /// The first and last copper layer of a blind or buried via.
    ViaSpan,
    /// The same, or null for a via through the whole board.
    ViaSpanOrThrough,
    /// An assembly profile UUID from inspection.
    AssemblyProfileId,
    /// Immutable assembly profile content, or null to retire the addressed profile.
    AssemblyProfile,
    /// Positive content revision or null to clear a board adoption.
    AssemblyProfileRevision,
    /// Optional ordering and sheet numbering for one preview.
    AnnotationOptions,
    /// Stable non-nil UUID chosen when authoring an output recipe.
    OutputRecipeId,
    /// Complete authored output recipe content, or null to remove it.
    OutputRecipeContent,
    /// Ordered placement CSV columns with optional custom header titles.
    PlacementColumns,
    /// Stable non-nil UUID of an assembly variant; a new UUID when creating one.
    VariantId,
    /// An assembly variant UUID, or null for Base.
    VariantSelection,
    /// A BOM file format.
    BomFormat,
    /// A board statistics file format: csv or json.
    StatisticsFormat,
    /// How an export returns its files: zip for one archive.
    ArchiveFormat,
    /// The density of the board's laminate in kg/m³.
    LaminateDensity,
    /// Fitted choices by component ID: true, false, or null to follow Base again.
    VariantPopulation,
    /// Field overrides by component ID: an object of field ID to text or null, or null to clear.
    VariantOverrides,
    /// One part instance as `component-N`.
    ComponentId,
    /// The exact library part, package and manufacturer record a variant substitutes, or null.
    VariantSubstitute,
    /// A 3D model storage mode: link or embed.
    ModelStorageMode,
    /// Per-model storage choices, each an exact model record and link, embed or null.
    ModelStorageChoices,
    ClassRules,
    /// Sparse class-to-class minimum clearances keyed by another class UUID.
    ClassClearances,
    /// Sparse class thermal settings: connection, thermal gap and spoke width.
    ClassThermal,
    ClassSet,
    ClassId,
    PairId,
    PairName,
    PairRevision,
    PairSuffix,
    ClassTarget,
    /// The authored fields of a design rule.
    DesignRuleDraft,
    /// A unary rule lookup on one board object.
    DesignRuleQuery,
    /// A design rule UUID from inspection.
    DesignRuleId,
    DirectiveProject,
    SchematicDirectives,
    IntentVersion,
    IntentTarget,
    AuthoredIntent,
    /// Requested current in exact amperes for the track-capacity analysis.
    CurrentAmpere,
    /// Load pads with currents for the voltage-drop analysis.
    DropLoads,
    /// Optional voltage-drop limit in exact volts.
    DropLimitVolt,
    /// Allowed temperature rise in exact kelvin for the track-capacity analysis.
    TemperatureKelvin,
    /// Track capacity model and any user-supplied chart data.
    CapacityMethod,
    /// Exact overrides of an impedance cross-section's stackup values.
    ImpedanceSection,
    /// An impedance estimate's cover: `none` or an explicit planar cover.
    ImpedanceCover,
    /// A requested impedance band in whole milliohms.
    ImpedanceTarget,
    /// A caller-stated relative model error in millionths.
    ImpedanceErrorBound,
    /// Evaluation mode for `pcb.solve_routed_net` (`single`).
    RoutedImpedanceMode,
    /// Bounded search radius in nanometres for geometry-only nearest-neighbour distance.
    RoutedCouplingSearch,
    /// Maximum segment groups returned per page by `pcb.solve_routed_net`.
    RoutedGroupLimit,
    /// Sparse schematic wire appearance patch, or null to reset to theme defaults.
    NetAppearance,
    /// Distinct scoped nets in one batch edit.
    NetPropertyTargets,
    /// Sparse wire appearance and class membership changes for a batch.
    NetPropertyChanges,
    ClassAssignments,
    PartGroupAssignments,
    ViaDiameter,
    ViaDrill,
    ViaArrayCount,
    ViaArrayRadius,
    Closed,
    Locked,
    /// A non-nil stitch group UUID.
    StitchGroupId,
    /// A stitching grid pitch in nanometers.
    StitchPitch,
    StitchZones,
    /// Ordered unique non-nil track or circular arc UUIDs forming a fence chain.
    FenceTracks,
    /// Perpendicular distance from a track centerline to a fence via center, in nanometers.
    FenceOffset,
    /// Which side(s) of the route receive fence vias: `both`, `left` or `right`.
    FenceSides,
    BoardId,
    SheetId,
    CopperLayers,
    HierarchyId,
    /// A parent sheet pin, addressed by its child label's `label-N` ID.
    SheetPinId,
    Direction,
    /// A global label's drawn signal direction, or null for the plain tag.
    LabelShape,
    /// The way a hierarchical label's glyph extends from its wire anchor: `right`, `down`, `left` or `up`.
    LabelOrientation,
    SheetExtent,
    /// An ISO paper size spelling, such as `a4`.
    Paper,
    /// `landscape` or `portrait`.
    Orientation,
    /// A sheet template address, `{library, name, revision}`, or null for none.
    SheetTemplate,
    /// `project` or `sheet`.
    ParameterScope,
    /// `none`, `sheet` or `project` for opt-in package completion.
    PackageScope,
    /// A parameter name: an ASCII letter, then letters, digits and `_`.
    ParameterName,
    /// A bounded parameter value, or null to remove it.
    ParameterValue,
    /// A route posture spelling, such as `diagonal`.
    RoutePosture,
    RouteMode,
    DragMode,
    RouteFixed,
    /// A route planner's probe budget.
    RouteBudget,
    /// Rows per ranked list in a placement report.
    PlacementReportLimit,
    /// A bounded text whose references are resolved.
    ParameterText,
    /// Bounded CSV/TSV pin-table text for preview.
    PinTableText,
    /// Delimiter spelling for pin-table parsing.
    PinTableDelimiter,
    /// Optional column-index mapping for pin-table preview.
    PinTableMapping,
    /// Bounded BSDL file text read as a pin table.
    BsdlText,
    /// Optional map from BSDL package name to an exact footprint reference.
    BsdlFootprints,
    /// IPC-7351 package dimensions and process tolerances for land pattern comparison.
    LandPatternInput,
    /// Non-negative nanometer tolerance limit for land pattern deviation checks.
    LandPatternTolerance,
    /// Identity and body length of a footprint generated from a land pattern.
    LandPatternFootprint,
    /// A built-in package preset with the density level and process tolerances to apply.
    LandPatternPreset,
    /// `"all"` or distinct unit IDs of a new part, placed together.
    PartUnits,
    /// Units per row when several units are placed together.
    UnitColumns,
    /// Clear gap between neighbouring units placed together, in nanometers.
    UnitSpacing,
    /// Model record metadata for an import.
    ModelMetadata,
    /// A STEP file as base64, bounded by the MCP frame.
    StepBase64,
    /// A fabrication ZIP as base64, bounded by the MCP frame.
    FabricationPackage,
    /// Fabrication files as `pcb.export_fabrication` returns them, each with a name and text.
    FabricationFiles,
    /// Coordinate origin selector for `pcb.export_assembly_drawing`: board_origin or placement_origin.
    AssemblyDrawingOrigin,
    /// Display name for a manufacturing package in `pcb.check_output_origins`.
    OutputOriginPackageName,
    /// Separately exported output origin records for `pcb.check_output_origins`.
    OutputOriginList,
}

impl ParamKind {
    /// Publish the parameter's JSON type and bounds to command clients.
    fn schema(self) -> Value {
        match self {
            Self::Relation(kind) => kind.schema(),
            Self::Artwork(kind) => kind.schema(),
            Self::Flag => json!({"type":"boolean"}),
            Self::ReferenceSides => board::reference_check::references_schema(),
            Self::ReferenceIntent => board::reference_intent::ReferenceIntent::schema(),
            Self::ReferenceProfileId => crate::non_nil_uuid_schema(),
            Self::ReviewReferenceBindings => board::reference_intent::ReferenceBinding::review_schema(),
            Self::ReferenceCopperMethod => json!({"type":"string","enum":["zone_fill"],"default":"zone_fill"}),
            Self::LogicalPartTerminal => {
                json!({"type":"object","properties":{"part":{"type":"string","pattern":"^component-[1-9][0-9]*$"},"terminal":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}},"required":["part","terminal"],"additionalProperties":false})
            }
            Self::DecouplingTies => decoupling::ties_schema(),
            Self::DecouplingLimit => json!({"type":["integer","null"],"minimum":1,"maximum":schematic::MAX_CENTER_NM}),
            Self::RatingRules => erc::voltage_rating::rules_schema(),
            Self::ErcFinding => erc::waivers::finding_schema(),
            Self::PinFunction => json!({"type":["string","null"],"minLength":1,"maxLength":pin_functions::MAX_NAME}),
            Self::NoConnectTargets => json!({"type":"array","minItems":1,"maxItems":no_connect::MAX_MARKERS,"items":Self::PartTerminal.schema()}),
            Self::PartTerminal => {
                json!({"oneOf":[{"type":"object","properties":{"part":{"type":"string","pattern":"^component-[1-9][0-9]*$"},"terminal":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}},"required":["part","terminal"],"additionalProperties":false},{"type":"object","properties":{"junction":{"type":"string","pattern":"^junction-[1-9][0-9]*$"}},"required":["junction"],"additionalProperties":false}]})
            }
            Self::ExternalText => json!({"type":"string","maxLength":clipboard_text::MAX_TEXT_BYTES}),
            Self::NetlistText => {
                json!({"type":"string","maxLength":netlist::compare::MAX_TEXT_BYTES,"description":"Netlist JSON text, at most 8 MiB when encoded as UTF-8."})
            }
            Self::BomText => {
                json!({"type":"string","maxLength":board::assembly::bom::compare::MAX_TEXT_BYTES,"description":"CSV or TSV text of a saved BOM, at most 8 MiB when encoded as UTF-8."})
            }
            Self::BomFieldNames => board::assembly::bom::check::names_schema(),
            Self::BomSeverities => board::assembly::bom::check::severity_schema(),
            Self::AltiumSchematicText => json!({"type":"string","maxLength":altium_import::MAX_TEXT_BYTES,
                "description":"An Altium ASCII .SchDoc's text, at most 8 MiB when encoded as UTF-8."}),
            Self::KicadSchematicText => json!({"type":"string","maxLength":kicad_import::MAX_TEXT_BYTES,
                "description":"A .kicad_sch file's text, at most 8 MiB when encoded as UTF-8."}),
            Self::EasyedaArchive => json!({"type":"string","minLength":1,"maxLength":easyeda_import::MAX_TEXT_BASE64}),
            Self::EasyedaBoardText => json!({"type":"string","maxLength":easyeda_import::MAX_TEXT_BYTES,
                "description":"A .epru clipboard/file text, at most 8 MiB when encoded as UTF-8."}),
            Self::NetlistInputs => {
                json!({"type":"array","minItems":netlist::compare::MIN_INPUTS,"maxItems":netlist::compare::MAX_INPUTS,"items":{"oneOf":[
                    {"type":"string","enum":["open"],"description":"The open project, as it exports now"},
                    {"type":"object","properties":{"netlist":ParamKind::NetlistText.schema()},"required":["netlist"],"additionalProperties":false}
                ]}})
            }
            Self::NetlistReport => json!({"type":"string","enum":["summary","full"]}),
            Self::NetlistPinMap => {
                let pin = json!({"type":"object","properties":{"part":{"type":"string"},"terminal":{"type":"string"}},"required":["part","terminal"],"additionalProperties":false});
                json!({"type":"array","minItems":1,"maxItems":netlist::compare::MAX_PIN_MAP,"items":{
                    "type":"object","properties":{"reference":pin,"twin":pin},"required":["reference","twin"],"additionalProperties":false
                }})
            }
            Self::Ipc2581Xml => {
                json!({"type":"string","maxLength":board::stack_exchange::MAX_XML_BYTES,"description":"IPC-2581 XML text, at most 16 MiB when encoded as UTF-8."})
            }
            Self::UtcTimestamp => json!({"type":"string","pattern":"^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}Z$"}),
            Self::StackupName => json!({"type":"string","minLength":1,"maxLength":board::stack_exchange::MAX_STACKUP_NAME_CHARS}),
            Self::ClipboardUnits => json!({"type":"string","enum":["mm","mil"]}),
            Self::BoardSelection => json!({"type":"object","properties":{
                "footprints":{"type":"array","maxItems":4096,"uniqueItems":true,"items":ParamKind::FootprintId.schema()},
                "drawings":{"type":"array","maxItems":512,"uniqueItems":true,"items":ParamKind::DrawingId.schema()},
                "tracks":{"type":"array","maxItems":board::track::MAX_TRACKS,"uniqueItems":true,"items":ParamKind::DrawingId.schema()},
                "vias":{"type":"array","maxItems":board::track::MAX_VIAS,"uniqueItems":true,"items":ParamKind::DrawingId.schema()},
                "zones":{"type":"array","maxItems":board::zones::MAX_ZONES,"uniqueItems":true,"items":ParamKind::DrawingId.schema()},
                "arcs":{"type":"array","maxItems":board::arc::MAX_ARCS,"uniqueItems":true,"items":canonical_non_nil_uuid_schema()}
            },"additionalProperties":false}),
            Self::SchematicPasteTargets => {
                json!({"type":"object","maxProperties":sheets::MAX_SHEETS,"additionalProperties":{"type":"object","properties":{"sheet":ParamKind::SheetId.schema(),"at":ParamKind::Point.schema()},"required":["sheet","at"],"additionalProperties":false}})
            }
            Self::ClipboardLayers => json!({"type":"object","maxProperties":128,"additionalProperties":ParamKind::DrawingId.schema()}),

            Self::ClipboardHierarchyObjects => {
                json!({"type":"array","maxItems":128,"uniqueItems":true,"items":{"type":"string","pattern":"^(sheet-symbol|label)-[1-9][0-9]*$"}})
            }
            Self::ClipboardText => json!({"type":"string","maxLength":clipboard::MAX_BYTES}),
            Self::ReferencePolicy => json!({"type":"string","enum":["renumber","preserve"]}),
            Self::ErcSeverities => json!({
                "type":"object",
                "properties":{"lone_global_label":{"type":"string","enum":["ignore","warning","error"]}},
                "additionalProperties":false
            }),
            Self::CreateBoard => json!({"type":"boolean"}),
            Self::PartMetadata => schematic::fields::metadata_schema(),
            Self::SimulationSource => schematic::source::schema(),
            Self::SimulationSetup => simulation_setup::configuration_schema(),
            Self::CommentId => json!({"type":"string","format":"uuid"}),
            Self::CommentText => json!({"type":"string","minLength":1,"maxLength":review_comments::MAX_TEXT}),
            Self::CommentAuthor => json!({"type":"string","minLength":1,"maxLength":review_comments::MAX_AUTHOR}),
            Self::CommentObject => review_comments::Object::schema(),
            Self::PartFieldEdits => part_instances::fields::edits_schema(),
            Self::FootprintRevisionUpdates => library::sources::footprint_revision_updates_schema(),
            Self::UnconnectedPads => {
                json!({"type":"array","maxItems":board::definition::MAX_PADS,"uniqueItems":true,"items":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}})
            }
            Self::OptionalNativeId => json!({"type":["string","null"],"minLength":1,"maxLength":64}),
            Self::NativeReference => {
                json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["library","id","revision"],"properties":{"library":Self::LibrarySource.schema(),"id":Self::LibrarySource.schema(),"revision":Self::DefinitionRevision.schema()}}]})
            }
            Self::PartRequirements => crate::library::parts::requirements_schema(),
            Self::CompareRequirements => crate::library::parts::unit_requirements_schema(),
            Self::CompareFields => json!({"type":"array","maxItems":64,"uniqueItems":true,"items":{"type":"string"}}),
            Self::CompareCandidates => {
                json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"object","additionalProperties":false,"required":["kind","library","id","revision"],"properties":{"kind":{"enum":["part","manufacturer_part"]},"library":Self::LibrarySource.schema(),"id":Self::LibrarySource.schema(),"revision":Self::DefinitionRevision.schema()}}})
            }
            Self::ReferenceText => board::reference::Text::schema(),
            Self::ReferenceSettings => board::reference::bulk::Settings::schema(),
            Self::ReferenceResets => board::reference::bulk::Settings::reset_schema(),
            Self::FieldLayouts => schematic::fields::layouts_schema(),
            Self::TextLayout => schematic::fields::layouts_schema()["additionalProperties"].clone(),
            Self::DefinitionRevision => json!({"type":"integer","minimum":1,"maximum":u32::MAX}),
            Self::LibraryDigest => json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
            Self::LibrarySource => json!({"type":"string","minLength":1,"maxLength":64}),
            // Use an absolute end check in both ECMAScript and Python's JSON Schema validator.
            Self::LifecyclePolicy => json!({"type":"object","additionalProperties":false,"required":["scheme","states"],"properties":{
                "scheme":{"type":"object","additionalProperties":false,"required":["library","id","revision"],"properties":{"library":Self::LibrarySource.schema(),"id":Self::LibrarySource.schema(),"revision":Self::DefinitionRevision.schema()}},
                "states":{"type":"array","minItems":1,"maxItems":64,"items":{"type":"object","additionalProperties":false,"required":["id","label","disposition"],"properties":{"id":{"type":"string","minLength":1,"maxLength":256,"pattern":"^[a-z0-9]+(?:[a-z0-9-]*[a-z0-9])?(?![\\s\\S])"},"label":{"type":"string","minLength":1,"maxLength":256,"pattern":"^[^\\s\u{feff}\\x00-\\x1f\\x7f-\\x9f](?:[^\\x00-\\x1f\\x7f-\\x9f]*[^\\s\u{feff}\\x00-\\x1f\\x7f-\\x9f])?(?![\\s\\S])"},"disposition":{"enum":["draft","released","deprecated","obsolete"]}}}}}}),
            Self::LibraryDocuments => {
                json!({"type":"object","maxProperties":library::sources::MAX_FILES,"additionalProperties":{"type":"string","maxLength":library::sources::MAX_FILE_BYTES}})
            }
            Self::CheckDocuments => json!({
                "type":"object",
                "maxProperties":library::sources::MAX_FILES,
                "if":{"minProperties":1},
                "then":{"required":["library.json"]},
                "propertyNames":{"anyOf":[{"const":"library.json"},{
                    "pattern":r"^(symbols|footprints|categories|parts|manufacturer-parts|models|lifecycle-assertions)/[^./\\][^/\\]{0,122}\.json$",
                    "not":{"pattern":r"[\u0000-\u001f\u007f-\u009f]"}
                }]},
                "additionalProperties":{"type":"string","maxLength":library::sources::MAX_FILE_BYTES}
            }),
            Self::ProjectLibraryDraft => json!({"type":"object"}),
            Self::PartDraft => {
                json!({"type":"object","description":"Bounded native reusable or manufacturer part draft record"})
            }
            Self::CategoryDraft => {
                json!({"type":"object","description":"Bounded native pcbcraft-category/1 record"})
            }
            Self::AuthoringItem => {
                json!({"type":"object","description":"A bounded pcbcraft-library-item authoring envelope from the editor; not a filesystem path"})
            }
            Self::PinRemaps => authoring::remap::schema(),
            Self::RemapBaseRevision => authoring::remap::Scalar::BaseRevision.schema(),
            Self::PinTableText => json!({"type":"string","maxLength":authoring::pin_table::MAX_BYTES}),
            Self::PinTableDelimiter => authoring::pin_table::delimiter_schema(),
            Self::PinTableMapping => authoring::pin_table::mapping_schema(),
            Self::BsdlText => json!({"type":"string","maxLength":authoring::pin_table::bsdl::MAX_BYTES}),
            Self::BsdlFootprints => authoring::pin_table::bsdl::footprints_schema(),
            Self::LandPatternInput => board::land_pattern::deviation::input_schema(),
            Self::LandPatternTolerance => json!({"type":"integer","minimum":0,"maximum":i64::MAX}),
            Self::LandPatternFootprint => board::land_pattern::generate::request_schema(),
            Self::LandPatternPreset => board::land_pattern::presets::request_schema(),
            Self::PartUnits => {
                json!({"oneOf":[{"type":"string","enum":["all"]},{"type":"array","minItems":1,"maxItems":part_instances::units::MAX_PLACED_UNITS,"uniqueItems":true,"items":Self::LibrarySource.schema()}]})
            }
            Self::UnitColumns => json!({"type":"integer","minimum":1,"maximum":part_instances::units::MAX_PLACED_UNITS}),
            Self::UnitSpacing => json!({"type":"integer","minimum":0,"maximum":part_instances::units::MAX_UNIT_SPACING_NM}),
            Self::ModelMetadata => library::model_import::metadata_schema(),
            Self::StepBase64 => json!({"type":"string","minLength":1,"maxLength":library::model_import::MAX_TRANSPORT_BASE64}),
            Self::FabricationPackage => {
                json!({"type":"string","minLength":1,"maxLength":board::fabrication::review::connectivity::MAX_TRANSPORT_BASE64})
            }
            Self::FabricationFiles => json!({"type":"array","minItems":1,"maxItems":board::fabrication::review::connectivity::MAX_FILES,"items":{
                "type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":board::fabrication::review::connectivity::MAX_FILE_NAME},"contents":{"type":"string"}},
                "required":["name","contents"],"additionalProperties":false}}),
            Self::AssemblyDrawingOrigin => json!({"type":"string","enum":["board_origin","placement_origin"]}),
            Self::OutputOriginPackageName => json!({"type":"string","minLength":1,"maxLength":board::origin::check::MAX_OUTPUT_NAME}),
            Self::OutputOriginList => board::origin::check::outputs_schema(),
            Self::LibraryQuery => json!({"type":"string","maxLength":128}),
            Self::LibraryKind => json!({"type":"string","enum":["symbol","footprint","category","part","manufacturer_part","model"]}),
            Self::CheckStage => json!({"type":"string","enum":["edit","publish","place"]}),
            Self::CheckSeverities => library::check::severity_schema(),
            Self::CheckPaste => library::check::paste_schema(),
            Self::LibraryQuantity => {
                json!({"type":"string","enum":["resistance","capacitance","inductance","voltage","current","power","frequency","time","length","temperature","ratio"]})
            }
            Self::ZoneOptions => board::zones::options_schema(),
            Self::OutlinePullback => board::zones::pullback_schema(),
            Self::OutlineTie => board::zones::outline_tie_schema(),
            Self::ZonePoints | Self::ZoneMask => {
                let mut schema = board::drawing::geometry_schema(board::drawing::MAX_POINTS);
                schema["minItems"] = json!(3);
                schema
            }
            Self::ZoneHoles => json!({"type":"array","maxItems":board::zones::MAX_POINTS / 3,"items":Self::ZonePoints.schema()}),
            Self::RegionBounds => {
                json!({"type":"object","properties":{"min":point_schema(),"max":point_schema()},"required":["min","max"],"additionalProperties":false})
            }
            Self::RegionKinds => {
                json!({"type":"array","minItems":1,"maxItems":board::region::KINDS.len(),"uniqueItems":true,"items":{"enum":board::region::KINDS}})
            }
            Self::ConnectivityTarget => board::connectivity_selection::Target::schema(),
            Self::MatchObject => json!({"anyOf":[Self::DrawingId.schema(),Self::FootprintId.schema()]}),
            Self::MatchProperties => {
                let names = board::matching_objects::Property::ALL.map(board::matching_objects::Property::as_str);
                json!({"type":"array","minItems":1,"maxItems":names.len(),"uniqueItems":true,"items":{"enum":names}})
            }
            Self::BusSelectionTarget => board::bus_selection::target_schema(),
            Self::SheetKinds => {
                let kinds = schematic::sheet_inspect::KINDS;
                json!({"type":"array","minItems":1,"maxItems":kinds.len(),"uniqueItems":true,"items":{"enum":kinds}})
            }
            Self::PageOffset => json!({"type":"integer","minimum":0,"maximum":u32::MAX}),
            Self::PageLimit => json!({"type":"integer","minimum":1,"maximum":board::region::MAX_LIMIT}),
            Self::PrintStyle => json!({"type":"string","enum":schematic_pdf::PrintStyle::ALL.map(|(_, name)| name)}),
            Self::PageReferenceLimit => json!({"type":"integer","minimum":page_references::LIMITS.start(),"maximum":page_references::LIMITS.end()}),
            Self::PageBytes => json!({"type":"integer","minimum":board::region::MIN_MAX_BYTES,"maximum":board::region::MAX_MAX_BYTES}),
            Self::ZoneIds => {
                json!({"type":"array","minItems":1,"maxItems":board::zones::MAX_ZONES,"uniqueItems":true,"items":Self::DrawingId.schema()})
            }
            Self::ZoneLayers => {
                json!({"type":"array","minItems":1,"maxItems":board::zones::MAX_LAYERS,"uniqueItems":true,"items":non_nil_uuid_schema()})
            }
            Self::FillRegion => {
                let coordinate = Self::Coordinate.schema();
                json!({"type":"object","properties":{"min_x_nm":coordinate,"min_y_nm":coordinate,"max_x_nm":coordinate,"max_y_nm":coordinate},"required":["min_x_nm","min_y_nm","max_x_nm","max_y_nm"],"additionalProperties":false})
            }
            Self::FillPointLimit => json!({"type":"integer","minimum":1,"maximum":board::fill::inspect::MAX_POINTS}),
            Self::RouteQualityLimit => json!({"type":"integer","minimum":1,"maximum":board::route_quality::MAX_LIMIT}),
            Self::DrawingIds => {
                json!({"type":"array","minItems":1,"maxItems":board::drawing::MAX_ITEMS,"uniqueItems":true,"items":non_nil_uuid_schema()})
            }
            Self::OutlineLayerId => non_nil_uuid_schema(),
            Self::DrawingPoints => {
                let mut schema = board::drawing::geometry_schema(board::drawing::MAX_FILLED_POINTS);
                schema["minItems"] = json!(1);
                schema
            }
            Self::SplitLine => board::drawing::geometry_schema(board::zones::reshape::MAX_LINE_POINTS),
            Self::DrawingArcs => board::drawing::arcs_schema(),
            Self::BoardDrawingText => {
                json!({"type":"object","additionalProperties":false,"required":["content","height_nm","width_nm","rotation_mdeg","horizontal","vertical","mirrored"],"properties":{
                    "content":{"type":"string","minLength":1,"maxLength":128},
                    "height_nm":{"type":"integer","minimum":100000,"maximum":10000000},
                    "width_nm":{"type":"integer","minimum":100000,"maximum":10000000},
                    "rotation_mdeg":{"type":"integer","minimum":0,"maximum":359999},
                    "horizontal":{"enum":["start","middle","end"]},
                    "vertical":{"enum":["top","middle","bottom"]},
                    "mirrored":{"type":"boolean"}
                }})
            }
            Self::BoardDrawingCode => board::drawing::code::schema(),
            Self::DrawingId => json!({"type":"string","format":"uuid"}),
            Self::OutlineCornerStyle => json!({"type":"string","enum":["chamfer","round","fillet"]}),
            Self::CircularGuide => board::circular_guide::address_schema(),
            Self::CircularRoutePrefix => {
                let Some(route) = command(ADD_TRACKS) else { return json!({"not":{}}) };
                let mut schema = route.parameter_schema(Some("expected_revision"));
                if let Some(properties) = schema["properties"].as_object_mut() {
                    for name in ["board", "expected_revision", "dry_run", "remove_loops", "remove_vias", "round_joints"] {
                        properties.remove(name);
                    }
                }
                schema
            }
            Self::OutlineCornerSize => json!({"type":"integer","minimum":1,"maximum":crate::schematic::MAX_CENTER_NM}),
            Self::OutlineDimension => json!({"type":"string","enum":["edge_length","width","height","corner"]}),
            Self::OutlineDimensionAnchor => json!({"type":"string","enum":["start","end"]}),
            Self::OutlineDimensionLength => json!({"type":"integer","minimum":1,"maximum":board::drawing::dimensions::MAX_DIMENSION_NM}),
            Self::OutlineVertexIndex => json!({"type":"integer","minimum":0,"maximum":board::drawing::MAX_FILLED_POINTS - 1}),
            Self::OutlineCorners => json!({
                "type":"array",
                "minItems":1,
                "maxItems":board::drawing::MAX_FILLED_POINTS,
                "uniqueItems":true,
                "items":{"type":"integer","minimum":0,"maximum":board::drawing::MAX_FILLED_POINTS - 1}
            }),
            Self::TrackId => non_nil_uuid_schema(),
            Self::TrackPath => board::track::path_schema(),
            Self::BundleJoints => board::track::bundle_route::joints_schema(),
            Self::BundleStartIndices => board::track::bundle_route::start_indices_schema(),
            Self::ArcTracks => board::arc::schema(),
            Self::ArcIds => {
                json!({"type":"array","minItems":1,"maxItems":board::arc::MAX_ARCS,"uniqueItems":true,"items":canonical_non_nil_uuid_schema()})
            }
            Self::CornerRadius => json!({"type":"integer","minimum":1,"maximum":board::round_corners::MAX_RADIUS_NM}),
            Self::CornerRadiusWidths => json!({"type":"number","exclusiveMinimum":0,"maximum":100}),
            Self::TeardropEdits => board::teardrop::schema(),
            Self::MatchingMembers => board::matching_groups::members_schema(),
            Self::MatchingReference => board::matching_groups::reference_schema(),
            Self::MatchingMember => board::matching_groups::member_schema(),
            Self::MatchingPairMember => board::matching_groups::pair_member_schema(),
            Self::MatchingTolerance => board::matching_groups::tolerance_schema(),
            Self::Finding => board::drc::waivers::finding_schema(),
            Self::MatchingPairSkew => board::matching_groups::pair_skew_schema(),
            Self::PreviousRoute => {
                let mut schema = board::track::path_schema();
                schema["minItems"] = json!(0);
                schema
            }
            Self::LayerChanges => board::track::layer_changes_schema(),
            Self::SidewaysSteps => board::track::sideways_steps_schema(),
            Self::ViaMoves => board::track::replacements::via_moves_schema(),
            Self::BlockLayoutTargets => board::replication::layout::targets_schema(),
            Self::BlockLayoutItems => board::replication::layout::items_schema(),
            Self::TrackReplacements => board::track::replacements::schema(),
            Self::TrackEnds => {
                json!({"type":"array","minItems":1,"maxItems":board::track::MAX_TRACKS,"items":{"type":"object","properties":{"track":{"type":"string","format":"uuid"},"start":point_schema(),"end":point_schema(),"bends":{"type":"array","maxItems":board::track::MAX_PATH_POINTS-2,"items":point_schema()}},"required":["track","start","end"],"additionalProperties":false}})
            }
            Self::AlignMode => json!({"type":"string","enum":ALIGN_MODES}),
            Self::MeanderSide => json!({"type":"string","enum":board::track::meander::Side::ALL}),
            Self::MeanderLayout => json!({"type":"string","enum":board::track::meander::Layout::ALL}),
            Self::PairConverge => json!({"type":"string","enum":board::track::PAIR_CONVERGE}),
            Self::PlacementDirection => json!({"type":"string","enum":board::near::DIRECTIONS}),
            Self::CircleRadius => board::transform::circle::radius_schema(),
            Self::CircleStart => board::transform::circle::angle_schema(0),
            Self::CircleStep => board::transform::circle::angle_schema(1),
            Self::CircleFacing => json!({"type":"string","enum":["keep","center","outward"]}),
            Self::CircleOrder => json!({"type":"string","enum":["given","reference","current"]}),
            Self::ArrayFootprintIds => board::transform::array::footprint_ids_schema(),
            Self::FootprintArrayKind => board::transform::array::kind_schema(),
            Self::ArrayCoordinateFrame => board::transform::array::coordinate_frame_schema(),
            Self::ArrayGridAxis => board::transform::array::grid_axis_schema(),
            Self::ArrayPitch => board::transform::array::pitch_schema(),
            Self::ArrayGridAnchor => board::transform::array::grid_anchor_schema(),
            Self::ArrayCircularCount => board::transform::array::circular_count_schema(),
            Self::FootprintPitch => json!({"type":"integer","minimum":1,"maximum":board::transform::MAX_FOOTPRINT_PITCH_NM}),
            Self::HeightArea => {
                json!({"type":"object","properties":{"min":point_schema(),"max":point_schema()},"required":["min","max"],"additionalProperties":false})
            }
            Self::InstalledHeights => {
                json!({"type":"object","maxProperties":board::height::MAX_HEIGHTS,"additionalProperties":Self::RuleLength.schema()})
            }
            Self::SymbolIds => json!({"type":"array","minItems":1,"maxItems":MAX_SYMBOLS,"uniqueItems":true,"items":Self::SymbolId.schema()}),
            Self::SymbolAxis => json!({"type":"string","enum":schematic::align::AXES}),
            Self::SymbolAlignAnchor => json!({"type":"string","enum":schematic::align::ALIGN_ANCHORS}),
            Self::SymbolDistributeAnchor => json!({"type":"string","enum":schematic::align::DISTRIBUTE_ANCHORS}),
            Self::SymbolPitch => json!({"type":"integer","minimum":1,"maximum":2 * MAX_CENTER_NM}),
            Self::SymbolSpan => json!({"type":"integer","minimum":0,"maximum":2 * MAX_CENTER_NM}),
            Self::SchematicGrid => json!({"type":"integer","minimum":schematic::align::MIN_GRID_NM,"maximum":schematic::align::MAX_GRID_NM}),
            Self::BoardSide => json!({"type":"string","enum":["front","back"]}),
            Self::BoardRules => board::rules::schema(),
            Self::ImpedanceTopology => json!({"type":"string","enum":board::impedance::Topology::ALL}),
            Self::ImpedanceMode => json!({"type":"string","enum":board::impedance::CalculationMode::ALL}),
            Self::ImpedanceSignalLayer => non_nil_uuid_schema(),
            Self::ImpedanceReferenceLayers => {
                let mut item = non_nil_uuid_schema();
                item["pattern"] = json!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\\s\\S])");
                json!({"type":"array","minItems":1,"maxItems":2,"uniqueItems":true,"items":item})
            }
            Self::ImpedanceLength => json!({"type":"integer","minimum":1,"maximum":MAX_CENTER_NM}),
            Self::ImpedanceTargetMilliohm => json!({"type":"integer","minimum":1,"maximum":u64::MAX}),
            Self::ImpedanceCrossSection => board::impedance::cross_section_schema(),
            Self::ImpedanceCoverHeight => json!({"type":"integer","minimum":1,"maximum":100_000_000}),
            Self::ImpedanceCoverDk => json!({"type":"integer","exclusiveMinimum":1_000_000,"maximum":1_000_000_000}),
            Self::ImpedanceSelector => json!({
                "type":"object",
                "properties":{
                    "frequency_hz":{"type":"integer","minimum":1,"maximum":u64::MAX},
                    "value_kind":{"type":"string","enum":["test","design"]},
                    "axis":{"type":"string","enum":["x","y","z"]},
                    "method":{"type":"string"},
                    "basis":{"type":"string","enum":["typical","minimum","maximum","measured"]},
                    "report_index":{"type":"integer","minimum":0,"maximum":u32::MAX}
                },
                "additionalProperties":false
            }),
            Self::HoleSpacing => board::rules::hole_spacing_schema(),
            Self::SolderMask => board::rules::solder_mask_schema(),
            Self::ParallelRuns => board::rules::parallel_runs_schema(),
            Self::ParallelRunNets => json!({"type":"array","minItems":2,"maxItems":2,"items":Self::ClassTarget.schema()}),
            Self::PlacementOrigin => board::origin::schema(),
            Self::DxfLayers => {
                json!({"type":"array","maxItems":board::setup::MAX_LAYERS,"uniqueItems":true,"items":canonical_non_nil_uuid_schema()})
            }
            Self::DxfUnits => json!({"type":"string","enum":["mm","inch"]}),
            Self::FabricationProfile => board::drc::capability::profile_schema(),
            Self::RuleSet => rule_set::document_schema(),
            Self::RuleCsv => json!({"type":"string","maxLength":rule_set::MAX_BYTES}),
            Self::TestPointTarget => board::test_points::target_schema(),
            Self::PlacedPadProperties => {
                json!({"type":["object","null"],"description":"Complete footprint pad properties in native coordinates, or null to reset the placed pad"})
            }
            Self::PhysicalPadId => json!({"type":"string","pattern":"^[A-Za-z0-9_+\\-]{1,8}$"}),
            Self::TestPointPurpose => json!({"type":"string","enum":["assembly","fabrication"]}),
            Self::TestPointSides => json!({"enum":["top","bottom","both",null]}),
            Self::NonNegativeMillimeters => json!({"type":"number","minimum":0,"maximum":1_000_000}),
            Self::PositiveNumber => json!({"type":"number","exclusiveMinimum":0,"maximum":1_000_000}),
            Self::TestPointFace => json!({"type":"string","enum":["top","bottom"]}),
            Self::TestPointCount => json!({"type":"integer","minimum":1,"maximum":board::test_points::choose::MAX_PER_NET,"default":1}),
            Self::ViaProtection => board::via_protection::schema(),
            Self::ViaSpan => board::via_span::schema(false),
            Self::ViaSpanOrThrough => board::via_span::schema(true),
            Self::AssemblyProfileId => json!({"type":"string","format":"uuid"}),
            Self::OutputRecipeId => non_nil_uuid_schema(),
            Self::VariantId => non_nil_uuid_schema(),
            Self::VariantSelection => json!({"oneOf":[{"type":"null"},non_nil_uuid_schema()]}),
            Self::BomFormat => json!({"type":"string","enum":board::assembly::bom::FORMATS}),
            Self::StatisticsFormat => json!({"type":"string","enum":board::statistics::FORMATS}),
            Self::ArchiveFormat => json!({"type":"string","enum":board::fabrication::ARCHIVE_FORMATS}),
            Self::LaminateDensity => {
                json!({"type":"integer","minimum":board::mass::LAMINATE_DENSITIES.start(),"maximum":board::mass::LAMINATE_DENSITIES.end()})
            }
            Self::ModelStorageMode => json!({"type":"string","enum":["link","embed"]}),
            Self::ModelStorageChoices => json!({"type":"array","minItems":1,"maxItems":part_instances::model_storage::MAX_MODEL_CHOICES,
                "items":{"type":"object","additionalProperties":false,"required":["model","mode"],"properties":{
                    "model":{"type":"object","additionalProperties":false,"required":["library","id","revision"],
                        "properties":{"library":Self::LibrarySource.schema(),"id":Self::LibrarySource.schema(),"revision":Self::DefinitionRevision.schema()}},
                    "mode":{"enum":["link","embed",null]}}}}),
            Self::VariantPopulation => json!({"type":"object","minProperties":1,
                "propertyNames":{"pattern":"^component-[1-9][0-9]*$"},"additionalProperties":{"type":["boolean","null"]}}),
            Self::VariantOverrides => json!({"type":"object","minProperties":1,"maxProperties":MAX_SYMBOLS,
                "propertyNames":{"pattern":"^component-[1-9][0-9]*$"},"additionalProperties":{"oneOf":[{"type":"null"},{"type":"object",
                    "maxProperties":board::assembly::variants::MAX_OVERRIDES,"additionalProperties":{"type":["string","null"],"maxLength":2048}}]}}),
            Self::ComponentId => json!({"type":"string","pattern":"^component-[1-9][0-9]*$"}),
            Self::VariantSubstitute => json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,
                "required":["library","definition","definition_revision","definition_digest"],
                "properties":{"library":Self::LibrarySource.schema(),"definition":Self::LibrarySource.schema(),
                    "definition_revision":Self::DefinitionRevision.schema(),"definition_digest":Self::LibraryDigest.schema(),
                    "package":Self::LibrarySource.schema(),"manufacturer":Self::NativeReference.schema(),"manufacturer_digest":Self::LibraryDigest.schema()},
                "if":{"required":["manufacturer"],"properties":{"manufacturer":{"type":"object"}}},"then":{"required":["manufacturer_digest"]}}]}),
            Self::OutputRecipeContent => board::output_recipe::schema(),
            Self::PlacementColumns => board::assembly::placement_columns_schema(),
            Self::AssemblyProfile => board::assembly_profile::schema(),
            Self::AssemblyProfileRevision => json!({"type":["integer","null"],"minimum":1,"maximum":u32::MAX}),
            Self::AnnotationOptions => annotation::options::schema(),
            Self::ClassRules => net_classes::rules_schema(),
            Self::ClassClearances => net_classes::clearances_schema(),
            Self::ClassThermal => net_classes::thermal_schema(),
            Self::ClassSet => net_classes::set_schema(),
            Self::ClassTarget => nets::class_target_schema(),
            Self::IntentVersion => json!({"type":"integer","const":nets::intent::CONTRACT_VERSION}),
            Self::IntentTarget => nets::intent::target_schema(),
            Self::AuthoredIntent => nets::intent::intent_schema(),
            Self::CurrentAmpere => board::power::current_schema(),
            Self::DropLoads => board::power::loads_schema(),
            Self::DropLimitVolt => board::power::drop_limit_schema(),
            Self::TemperatureKelvin => board::power::temperature_schema(),
            Self::CapacityMethod => board::power::chart::schema(),
            Self::ImpedanceSection => board::impedance::section_schema(),
            Self::ImpedanceCover => board::impedance::cover_schema(),
            Self::ImpedanceTarget => board::impedance::target_schema(),
            Self::ImpedanceErrorBound => board::impedance::error_bound_schema(),
            Self::RoutedImpedanceMode => board::impedance::routed_mode_schema(),
            Self::RoutedCouplingSearch => board::impedance::coupling_search_schema(),
            Self::RoutedGroupLimit => board::impedance::group_limit_schema(),
            Self::NetAppearance => nets::appearance_param_schema(),
            Self::NetPropertyTargets => nets::property_targets_schema(),
            Self::NetPropertyChanges => nets::property_changes_schema(),
            Self::ClassAssignments => nets::class_assignments_schema(),
            Self::PartGroupAssignments => part_groups::assignments_schema(),
            Self::ClassId => json!({"type":"string","format":"uuid"}),
            Self::DirectiveProject => non_nil_uuid_schema(),
            Self::SchematicDirectives => directives::schema(),
            Self::DesignRuleDraft => design_rules::draft_schema(),
            Self::DesignRuleQuery => design_rules::query_schema(),
            Self::DesignRuleId => json!({"type":"string","format":"uuid"}),
            Self::StitchGroupId => non_nil_uuid_schema(),
            Self::StitchZones => {
                json!({"type":"array","minItems":2,"maxItems":board::zones::MAX_ZONES,"uniqueItems":true,"items":non_nil_uuid_schema()})
            }
            Self::StitchPitch => json!({"type":"integer","minimum":1,"maximum":board::stitch::MAX_STITCH_PITCH_NM}),
            Self::FenceTracks => {
                json!({"type":"array","minItems":1,"maxItems":board::stitch::MAX_FENCE_LEGS,"uniqueItems":true,"items":non_nil_uuid_schema()})
            }
            Self::FenceOffset => json!({"type":"integer","minimum":1,"maximum":board::stitch::MAX_FENCE_OFFSET_NM}),
            Self::FenceSides => json!({"type":"string","enum":["both","left","right"]}),
            Self::PairId => json!({"type":"string", "format":"uuid", "not":{"const":uuid::Uuid::nil()}, "minLength":36,"maxLength":36,
                "pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$"}),
            Self::PairName => nets::pair_name_schema(),
            Self::PairRevision => json!({"type":"integer", "minimum":0, "maximum":u64::MAX}),
            Self::PairSuffix => nets::pair_suffix_schema(),
            Self::RuleLength => json!({"type":"integer","minimum":0,"maximum":MAX_CENTER_NM}),
            Self::HoleDrillMin => json!({"type":"integer","minimum":0,"maximum":board::rules::MAX_HOLE_DRILL_NM}),
            Self::HoleDrillMax => json!({"type":"integer","minimum":1,"maximum":board::rules::MAX_HOLE_DRILL_NM}),
            Self::CopperGap => json!({"type":"integer","minimum":1,"maximum":MAX_CENTER_NM}),
            Self::FindingSeverities => json!({"type":"array","items":{"type":"string","enum":["error","warning"]}}),
            Self::FindingKinds => json!({"type":"array","items":{"type":"string","enum":board::drc::FINDING_KINDS}}),
            Self::FindingNets => json!({"type":"array","items":board::drc::net_schema()}),
            Self::FindingOffset => json!({"type":"integer","minimum":0,"maximum":board::drc::MAX_PAGE_OFFSET}),
            Self::FindingLimit => json!({"type":"integer","minimum":1,"maximum":board::drc::MAX_LISTED}),
            Self::FindingFingerprint => json!({"type":"string","pattern":"^[0-9a-f]{32}$"}),
            Self::FindingCursor => json!({"type":"string","pattern":"^[A-Za-z0-9_-]+$","maxLength":board::drc::MAX_CURSOR_LEN}),
            Self::ViaDiameter => json!({"type":"integer","minimum":board::track::MIN_VIA_DRILL_NM + 1,"maximum":board::track::MAX_VIA_DIAMETER_NM}),
            Self::ViaDrill => json!({"type":"integer","minimum":board::track::MIN_VIA_DRILL_NM,"maximum":board::track::MAX_VIA_DIAMETER_NM - 1}),
            Self::ViaArrayCount => json!({"type":"integer","minimum":2,"maximum":board::track::MAX_VIAS}),
            Self::ViaArrayRadius => json!({"type":"integer","minimum":1,"maximum":MAX_CENTER_NM}),
            Self::TrackWidth => json!({"type":"integer","minimum":board::track::MIN_WIDTH_NM,"maximum":board::track::MAX_WIDTH_NM}),
            Self::TrackSegmentWidths => {
                json!({"type":"array","minItems":1,"maxItems":board::track::MAX_PATH_POINTS - 1,"items":Self::TrackWidth.schema()})
            }
            Self::TrackIds => {
                json!({"type":"array","minItems":1,"maxItems":board::track::MAX_TRACKS,"uniqueItems":true,"items":{"type":"string","format":"uuid"}})
            }
            Self::RetraceIds => {
                let mut schema = Self::TrackIds.schema();
                schema["maxItems"] = json!(board::track::retrace::MAX_SELECTION);
                schema
            }
            Self::RetraceTargets => {
                json!({"type":"array","minItems":1,"maxItems":board::track::retrace::MAX_SELECTION,"items":Self::ClassTarget.schema()})
            }
            Self::RetraceReview => board::track::retrace::review_schema(),
            Self::RetraceWiden => board::track::retrace::widen_schema(),
            Self::RetraceScope => json!({"type":"string","enum":["segment","whole_track"]}),
            Self::BoardProperty => json!({"type":"string","enum":board::track::property::NAMES}),
            Self::BoardPropertyValue => board::track::property::value_schema(),
            Self::PropertyCap => json!({"type":"integer","minimum":0,"maximum":board::track::MAX_TRACKS}),
            Self::Closed | Self::Locked => json!({"type":"boolean"}),
            Self::RoutePosture => board::route::posture_schema(),
            Self::DragMode => json!({"type":"string","enum":["shove","shove_vias","walkaround","highlight"]}),
            Self::RouteMode => json!({"type":"string","enum":["walkaround","shove","shove_vias","highlight"]}),
            Self::RouteFixed => board::route::fixed_schema(),
            Self::RouteBudget => board::route::budget_schema(),
            Self::GlossScope => json!({"type":"string","enum":board::track::gloss::SCOPE_NAMES}),
            Self::GlossStrength => json!({"type":"string","enum":board::track::gloss::Strength::NAMES}),
            Self::PlacementReportLimit => board::placement_report::limit_schema(),
            Self::SheetExtent => json!({"type":"integer","minimum":1,"maximum":2*MAX_CENTER_NM}),
            Self::HierarchyId => json!({"type":"string", "pattern":"^(sheet-symbol|label)-[1-9][0-9]*$"}),
            Self::SheetPinId => json!({"type":"string", "pattern":"^label-[1-9][0-9]*$"}),
            Self::Direction => json!({"type":"string", "enum":hierarchy::Direction::ALL.map(hierarchy::Direction::as_str)}),
            Self::LabelOrientation => json!({"type":"string", "enum":["right", "down", "left", "up"]}),
            Self::LabelShape => {
                let mut shapes: Vec<Value> = hierarchy::Direction::ALL.map(|d| json!(d.as_str())).into();
                shapes.push(Value::Null);
                json!({"enum":shapes})
            }
            Self::Paper => json!({"type":"string", "enum":sheets::page::Paper::ALL.map(sheets::page::Paper::as_str)}),
            Self::Orientation => json!({"type":"string", "enum":sheets::page::Orientation::ALL.map(sheets::page::Orientation::as_str)}),
            Self::SheetTemplate => {
                json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["library","name","revision"],"properties":{"library":{"type":"string","minLength":1,"maxLength":64},"name":{"type":"string","minLength":1,"maxLength":64},"revision":{"type":"integer","minimum":1}}}]})
            }
            Self::ParameterScope => json!({"type":"string", "enum":["project","sheet"]}),
            Self::PackageScope => json!({"type":"string", "enum":["none","sheet","project"], "default":"none"}),
            Self::ParameterName => json!({"type":"string", "pattern":"^[A-Za-z][A-Za-z0-9_]*$", "maxLength":parameters::MAX_NAME_LEN}),
            Self::ParameterValue => json!({"type":["string","null"], "maxLength":parameters::MAX_VALUE_LEN}),
            Self::ParameterText => json!({"type":"string", "maxLength":parameters::MAX_TEXT_LEN}),
            Self::BoardSetup => board::setup::BoardSetup::schema(),
            Self::SilkscreenSettings => json!({"type":"object","properties": {
                "text_height_nm":{"type":"integer","minimum":1,"maximum":10_000_000},
                "stroke_width_nm":{"type":"integer","minimum":1,"maximum":5_000_000},
                "pad_clearance_nm":{"type":"integer","minimum":0,"maximum":10_000_000},
                "text_readability":{"type":"string","enum":["off","bottom_or_right","bottom_or_left"],"default":"off"}
            },"required":["text_height_nm","stroke_width_nm","pad_clearance_nm"],"additionalProperties":false}),
            Self::BoardId | Self::SheetId | Self::NetId => json!({"type":"string", "format":"uuid"}),
            Self::NetTarget => {
                json!({"oneOf":[Self::Terminal.schema(),hierarchy_endpoint_schema("net_label"),hierarchy_endpoint_schema("label"),hierarchy_endpoint_schema("sheet_pin"),nets::anchor_schema()]})
            }
            Self::CopperLayers => json!({"type":"integer", "minimum":2,"maximum":64,"multipleOf":2}),
            Self::AutoHeal | Self::ConnectPins => json!({"type":"boolean","default":true}),
            Self::Disconnect | Self::KeepConnected | Self::KeepWires | Self::StrictErc => json!({"type":"boolean","default":false}),
            Self::Junctions => json!({"type":"array","maxItems":2,"uniqueItems":true,"items":Self::JunctionId.schema()}),
            Self::Selection => json!({"type":"object", "properties": {
                "symbols": {"type":"array", "maxItems":MAX_SYMBOLS, "uniqueItems":true, "items":Self::SymbolId.schema()},
                "wires": {"type":"array", "maxItems":MAX_WIRES, "uniqueItems":true, "items":Self::WireId.schema()},
                "net_labels": {"type":"array", "maxItems":net_labels::MAX_LABELS, "uniqueItems":true, "items":Self::NetLabelId.schema()},
                "texts": {"type":"array", "maxItems":sheet_text::MAX_TEXTS, "uniqueItems":true, "items":Self::SheetTextId.schema()},
                "graphics": {"type":"array", "maxItems":sheet_graphics::MAX_GRAPHICS, "uniqueItems":true, "items":Self::SheetGraphicId.schema()},
                "no_connects": {"type":"array", "maxItems":no_connect::MAX_MARKERS, "uniqueItems":true, "items":Self::PartTerminal.schema()},
                "buses": {"type":"array", "maxItems":buses::MAX_BUSES, "uniqueItems":true, "items":Self::BusId.schema()},
                "bus_entries": {"type":"array", "maxItems":buses::MAX_ENTRIES, "uniqueItems":true, "items":Self::BusEntryId.schema()},
                "sheets": {"type":"array", "maxItems":sheets::MAX_SHEETS, "uniqueItems":true, "items":{"type":"string","pattern":"^sheet-symbol-[1-9][0-9]*$"}},
                "hierarchical_labels": {"type":"array", "maxItems":hierarchy::MAX_LABELS, "uniqueItems":true, "items":Self::SheetPinId.schema()},
                "sheet_pins": {"type":"array", "maxItems":selection::MAX_SHEET_PINS, "uniqueItems":true, "items":Self::SheetPinId.schema()}
            }, "required":["symbols","wires"], "additionalProperties":false}),
            Self::TransformSelection => {
                let mut schema = Self::Selection.schema();
                if let Some(fields) = schema.as_object_mut() {
                    fields.remove("required");
                }
                schema
            }
            Self::NetLabelStyle => json!({"type":"string","enum":["local","global","bus"]}),
            Self::PasteLabelStyle => json!({"type":"string","enum":["local","global"]}),
            Self::NetLabelId => json!({"type":"string","pattern":"^net-label-[1-9][0-9]*$"}),
            Self::SheetTextId => json!({"type":"string","pattern":"^text-[1-9][0-9]*$"}),
            Self::BusId => json!({"type":"string","pattern":"^bus-[1-9][0-9]*$"}),
            Self::BusEntryId => json!({"type":"string","pattern":"^bus-entry-[1-9][0-9]*$"}),
            Self::BusPoints => json!({"type":"array","minItems":2,"maxItems":buses::MAX_POINTS,"items":point_schema()}),
            Self::BusEntryDirection => json!({"type":"string","enum":buses::Direction::ALL.map(buses::Direction::as_str)}),
            Self::TextHeight => json!({"type":"integer","minimum":sheet_text::HEIGHT_RANGE_NM.start(),"maximum":sheet_text::HEIGHT_RANGE_NM.end()}),
            Self::TextAlign => json!({"type":"string","enum":["start","middle","end"]}),
            Self::SheetGraphicId => json!({"type":"string","pattern":"^graphic-[1-9][0-9]*$"}),
            Self::GraphicShape => json!({"oneOf":[
                {"type":"object","properties":{"kind":{"const":"line"},"points":{"type":"array","minItems":2,"maxItems":sheet_graphics::MAX_POINTS,"items":point_schema()}},"required":["kind","points"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":"rectangle"},"start":point_schema(),"end":point_schema()},"required":["kind","start","end"],"additionalProperties":false}
            ]}),
            Self::GraphicStroke => {
                json!({"type":"integer","minimum":sheet_graphics::STROKE_RANGE_NM.start(),"maximum":sheet_graphics::STROKE_RANGE_NM.end()})
            }
            Self::LineStyle => json!({"type":"string","enum":["solid","dashed","dotted"]}),
            Self::Name | Self::Text => json!({"type": "string"}),
            // Use an absolute end check in both ECMAScript and Python's JSON Schema validator.
            Self::GlobPattern => json!({
                "type": "string",
                "minLength": 1,
                "maxLength": glob::MAX_PATTERN_CHARS,
                "pattern": "^[^\\u0000-\\u001f\\u007f-\\u009f]+(?![\\s\\S])",
            }),
            Self::PartFieldName => {
                // Rust trim uses Unicode White_Space; ECMAScript \s also includes U+FEFF.
                // Use an absolute end check in both ECMAScript and Python's JSON Schema validator.
                let controls = r"\u0000-\u001f\u007f-\u009f";
                let spaces = r"\u0020\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000";
                let edge = format!("[^{controls}{spaces}]");
                json!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": part_groups::MAX_FIELD_NAME_CHARS,
                    "pattern": format!("^{edge}(?:[^{controls}]*{edge})?(?![\\s\\S])"),
                })
            }
            Self::BoardRotation => json!({"type":"integer", "minimum":0, "maximum":359}),
            Self::FootprintId => json!({"type":"string", "pattern":"^footprint-[1-9][0-9]*$"}),
            Self::PartIds => {
                json!({"type":"array","minItems":1,"maxItems":MAX_SYMBOLS,"uniqueItems":true,"items":{"type":"string","pattern":"^component-[1-9][0-9]*$"}})
            }
            Self::FootprintIds => json!({"type":"array","minItems":1,"maxItems":MAX_SYMBOLS,"uniqueItems":true,"items":Self::FootprintId.schema()}),
            Self::RemovalLimit => json!({"type":"integer","minimum":0,"maximum":u32::MAX}),
            Self::BoardUpdateChangeIds => json!({"type":"array","uniqueItems":true,"items":{"type":"integer","minimum":1,"maximum":u32::MAX}}),
            Self::CircleFootprintIds => json!({
                "type":"array",
                "minItems":2,
                "maxItems":board::transform::circle::MAX_FOOTPRINTS,
                "uniqueItems":true,
                "items":Self::FootprintId.schema()
            }),
            Self::BlockFootprintIds => json!({
                "type":"array",
                "minItems":1,
                "maxItems":board::replication::MAX_SOURCE_PARTS,
                "uniqueItems":true,
                "items":Self::FootprintId.schema()
            }),
            Self::ResolveExistingFootprints => json!({"type":"boolean"}),
            Self::SymbolId => json!({"type": "string", "pattern": "^symbol-[1-9][0-9]*$"}),
            Self::FootprintDefinition => {
                json!({"type":"string", "enum":std::iter::once(FOOTPRINT_DEFINITION).chain(board::definition::BASIC_COMPONENT_IDS).collect::<Vec<_>>()})
            }
            Self::FootprintMapping => {
                json!({"type":"object","maxProperties":library::MAX_TERMINALS,"additionalProperties":{"oneOf":[{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"},{"type":"array","minItems":1,"maxItems":board::MAX_COMMAND_PADS_PER_TERMINAL,"uniqueItems":true,"items":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}}]}})
            }
            Self::PadNumber => json!({"type":"integer", "enum":[1, 2]}),
            Self::PadAddress => board::track::pad_address_schema(),
            Self::LandAddress => board::track::land_address_schema(),
            Self::FanoutPads => board::track::fanout::pads_schema(),
            Self::EscapePads => board::track::fanout::escape_pads_schema(),
            Self::FanoutDirection => board::track::fanout::direction_schema(),
            Self::FindText => schematic::replace_text::text_schema(false),
            Self::ReplacementText => schematic::replace_text::text_schema(true),
            Self::TextKinds => schematic::replace_text::kinds_schema(),
            Self::TextAddresses => schematic::replace_text::items_schema(),
            Self::FanoutNets => board::track::fanout::nets_schema(board::track::fanout::MAX_NET_FILTER),
            Self::TestPointNets => board::track::fanout::nets_schema(board::test_points::choose::MAX_NETS),
            Self::LabelPins => schematic::label_pins::pins_schema(),
            Self::LabelPinStyle => json!({"type":"string","enum":["local","global","hierarchical"]}),
            Self::LabelPinLength => schematic::label_pins::length_schema(),
            Self::FanoutReach => board::track::fanout::reach_schema(),
            Self::SymbolDefinition => json!({"type":"string","minLength":1,"maxLength":64}),
            Self::Displacement => json!({"type": "integer", "minimum": -2 * MAX_CENTER_NM, "maximum": 2 * MAX_CENTER_NM}),
            Self::Coordinate => json!({"type": "integer", "minimum": -MAX_CENTER_NM, "maximum": MAX_CENTER_NM}),
            Self::WireId => json!({"type": "string", "pattern": "^wire-[1-9][0-9]*$"}),
            Self::JunctionId => json!({"type": "string", "pattern": "^junction-[1-9][0-9]*$"}),
            Self::WireAnchor => {
                json!({"oneOf": [ParamKind::Terminal.schema(), {
                "type": "object", "properties": {"junction": {"type": "string", "pattern": "^junction-[1-9][0-9]*$"}}, "required": ["junction"], "additionalProperties": false
            }, point_schema(), {"type":"object","properties":{"wire":ParamKind::WireId.schema(),"at":point_schema()},"required":["wire","at"],"additionalProperties":false}, hierarchy_endpoint_schema("label"), hierarchy_endpoint_schema("sheet_pin"), hierarchy_endpoint_schema("net_label")]})
            }
            Self::WireEndpoint => {
                json!({"oneOf": [ParamKind::Terminal.schema(), {
                "type": "object", "properties": {"junction": ParamKind::JunctionId.schema()}, "required": ["junction"], "additionalProperties": false
            }, {"type":"object","properties":{"wire":ParamKind::WireId.schema(),"at":point_schema()},"required":["wire","at"],"additionalProperties":false}, hierarchy_endpoint_schema("label"), hierarchy_endpoint_schema("sheet_pin"), hierarchy_endpoint_schema("net_label")]})
            }
            Self::WireBends => json!({"type": "array", "maxItems": wire::MAX_BENDS, "items": point_schema()}),
            Self::Point => point_schema(),
            Self::DisplacementPoint => xy_schema(Self::Displacement),
            Self::Rotation => json!({"type": "integer", "enum": [0, 90, 180, 270]}),
            Self::MirrorAxis => json!({"type": "string", "enum": ["horizontal", "vertical"]}),
            Self::Revision => json!({"type": "integer", "minimum": 0}),
            // Both representations span the full unsigned 64-bit range, including zero.
            Self::JunctionRevision => json!({"oneOf": [Self::PairRevision.schema(), authoring::remap::Scalar::Runtime.schema()]}),
            Self::Terminal => json!({
                "type": "object",
                "properties": {
                    "symbol": {"type": "string", "pattern": "^symbol-[1-9][0-9]*$"},
                    "terminal": {"type": "string", "pattern": "^[A-Za-z0-9+_-]{1,8}$"},
                },
                "required": ["symbol", "terminal"],
                "additionalProperties": false,
            }),
        }
    }

    /// Report oversized footprint inputs before syntax validation or parsing copies their data.
    /// The caller supplies the parameter name; other kinds have no footprint capacity check.
    fn footprint_size_error(self, value: &Value) -> Option<String> {
        use board::{MAX_COMMAND_PADS_PER_TERMINAL, definition::MAX_PADS};
        use library::MAX_TERMINALS;
        match self {
            Self::FootprintMapping => {
                let mapping = value.as_object()?;
                if mapping.len() > MAX_TERMINALS {
                    return Some(format!("must contain at most {MAX_TERMINALS} terminal entries, not {}", mapping.len()));
                }
                let (terminal, count) = mapping.iter().find_map(|(terminal, pads)| {
                    let count = pads.as_array()?.len();
                    (count > MAX_COMMAND_PADS_PER_TERMINAL).then_some((terminal, count))
                })?;
                Some(format!("terminal {terminal:?} must map to at most {MAX_COMMAND_PADS_PER_TERMINAL} pads, not {count}"))
            }
            Self::UnconnectedPads => {
                let count = value.as_array()?.len();
                (count > MAX_PADS).then(|| format!("must contain at most {MAX_PADS} pads, not {count}"))
            }
            _ => None,
        }
    }

    /// Check the raw JSON value before a command reads it, without coercing strings or fractions.
    fn validate(self, value: &Value) -> Result<(), &'static str> {
        match self {
            Self::Relation(kind) => kind.validate(value),
            Self::Artwork(kind) => kind.validate(value),
            Self::ReferenceSides if value.is_object() => Ok(()),
            Self::ReferenceSides => Err("must contain an above or below layer/net pair"),
            Self::ReviewReferenceBindings if value.is_array() => Ok(()),
            Self::ReviewReferenceBindings => Err("must list distinct valid reference binding selectors"),
            Self::ReferenceCopperMethod if value == "zone_fill" => Ok(()),
            Self::ReferenceCopperMethod => Err("must be zone_fill"),
            Self::Flag => {
                if value.is_boolean() {
                    Ok(())
                } else {
                    Err("must be a boolean")
                }
            }
            // Each item is parsed by the command, so a refusal can name the offending index.
            Self::NoConnectTargets => {
                if value.as_array().is_some_and(|targets| (1..=no_connect::MAX_MARKERS).contains(&targets.len())) {
                    Ok(())
                } else {
                    // The count is no_connect::MAX_MARKERS; the assertion below keeps the text in step.
                    const _: () = assert!(no_connect::MAX_MARKERS == 4096);
                    Err("must list 1 to 4096 pin or wire-end targets")
                }
            }
            Self::PartTerminal => {
                if no_connect::Attachment::parse(value).is_some() {
                    Ok(())
                } else {
                    Err("must identify a part terminal or a dangling wire endpoint")
                }
            }
            Self::ExternalText if value.as_str().is_some_and(|s| s.len() <= clipboard_text::MAX_TEXT_BYTES) => Ok(()),
            Self::ClipboardUnits if serde_json::from_value::<clipboard_text::CoordinateUnits>(value.clone()).is_ok() => Ok(()),
            Self::ExternalText => Err("must be UTF-8 text of at most 64 KiB"),
            Self::NetlistText if value.as_str().is_some_and(|s| s.len() <= netlist::compare::MAX_TEXT_BYTES) => Ok(()),
            Self::BomText if value.as_str().is_some_and(|s| s.len() <= board::assembly::bom::compare::MAX_TEXT_BYTES) => Ok(()),
            Self::NetlistText | Self::BomText => Err("must be UTF-8 text of at most 8 MiB"),
            Self::BomFieldNames if board::assembly::bom::check::is_names(value) => Ok(()),
            Self::BomFieldNames => Err("must be at most 64 different names of 1 to 128 characters"),
            Self::BomSeverities if board::assembly::bom::check::is_severity(value) => Ok(()),
            Self::BomSeverities => Err("must map BOM check rules to error, warning or off"),
            Self::AltiumSchematicText if value.as_str().is_some_and(|s| s.len() <= altium_import::MAX_TEXT_BYTES) => Ok(()),
            Self::AltiumSchematicText => Err("must be UTF-8 text of at most 8 MiB"),
            Self::KicadSchematicText if value.as_str().is_some_and(|s| s.len() <= kicad_import::MAX_TEXT_BYTES) => Ok(()),
            Self::KicadSchematicText => Err("must be UTF-8 text of at most 8 MiB"),
            Self::EasyedaArchive if value.as_str().is_some_and(|s| !s.is_empty() && s.len() <= easyeda_import::MAX_TEXT_BASE64) => Ok(()),
            Self::EasyedaArchive => Err("must be base64 of an .epro2 archive of at most 8 MiB"),
            Self::EasyedaBoardText if value.as_str().is_some_and(|s| s.len() <= easyeda_import::MAX_TEXT_BYTES) => Ok(()),
            Self::EasyedaBoardText => Err("must be UTF-8 text of at most 8 MiB"),
            Self::NetlistInputs
                if value.as_array().is_some_and(|items| {
                    (netlist::compare::MIN_INPUTS..=netlist::compare::MAX_INPUTS).contains(&items.len())
                        && items.iter().all(|item| {
                            item == "open"
                                || item.as_object().is_some_and(|fields| {
                                    fields.len() == 1 && fields.get("netlist").is_some_and(|text| Self::NetlistText.validate(text).is_ok())
                                })
                        })
                }) =>
            {
                Ok(())
            }
            Self::NetlistInputs => Err("must list 2 to 8 inputs, each \"open\" or {\"netlist\": UTF-8 text of at most 8 MiB}"),
            Self::NetlistReport if matches!(value.as_str(), Some("summary" | "full")) => Ok(()),
            Self::NetlistReport => Err("must be summary or full"),
            Self::NetlistPinMap
                if value.as_array().is_some_and(|items| {
                    (1..=netlist::compare::MAX_PIN_MAP).contains(&items.len())
                        && items.iter().all(|item| {
                            let pin = |value: &Value| {
                                value.as_object().is_some_and(|fields| {
                                    fields.len() == 2
                                        && fields.get("part").is_some_and(Value::is_string)
                                        && fields.get("terminal").is_some_and(Value::is_string)
                                })
                            };
                            item.as_object().is_some_and(|fields| {
                                fields.len() == 2
                                    && fields.get("reference").is_some_and(pin)
                                    && fields.get("twin").is_some_and(pin)
                            })
                        })
                }) =>
            {
                Ok(())
            }
            Self::NetlistPinMap => Err("must list 1 to 16384 {reference, twin} pin pairs with string part and terminal"),
            Self::Ipc2581Xml if value.as_str().is_some_and(|s| s.len() <= board::stack_exchange::MAX_XML_BYTES) => Ok(()),
            Self::Ipc2581Xml => Err("must be UTF-8 text of at most 16 MiB"),
            Self::UtcTimestamp if value.as_str().is_some_and(board::stack_exchange::timestamp_pattern_valid) => Ok(()),
            Self::UtcTimestamp => Err("must be a UTC timestamp in YYYY-MM-DDTHH:MM:SSZ format"),
            Self::StackupName
                if value.as_str().is_some_and(|s| !s.is_empty() && s.chars().count() <= board::stack_exchange::MAX_STACKUP_NAME_CHARS) =>
            {
                Ok(())
            }
            Self::StackupName => Err("must be a non-empty stackup name of at most 80 characters"),
            Self::ClipboardUnits => Err("must be mm or mil"),
            Self::BoardSelection if board::clipboard::BoardSelection::parse(value).is_some() => Ok(()),
            Self::SchematicPasteTargets
                if serde_json::from_value::<BTreeMap<uuid::Uuid, board::clipboard::SchematicDestination>>(value.clone())
                    .is_ok_and(|m| m.len() <= sheets::MAX_SHEETS) =>
            {
                Ok(())
            }
            Self::ClipboardLayers if serde_json::from_value::<BTreeMap<uuid::Uuid, uuid::Uuid>>(value.clone()).is_ok_and(|m| m.len() <= 128) => {
                Ok(())
            }
            // The counts are board::track::MAX_TRACKS and MAX_VIAS; a test keeps the text in step.
            Self::BoardSelection if value["tracks"].as_array().is_some_and(|a| a.len() > board::track::MAX_TRACKS) => {
                Err("must select at most 65536 tracks")
            }
            Self::BoardSelection if value["vias"].as_array().is_some_and(|a| a.len() > board::track::MAX_VIAS) => {
                Err("must select at most 16384 vias")
            }
            Self::BoardSelection if value["arcs"].as_array().is_some_and(|a| a.len() > board::arc::MAX_ARCS) => {
                Err("must select at most 4096 circular arcs")
            }
            Self::BoardSelection => Err("must be bounded unique board object ID lists"),
            Self::SchematicPasteTargets => Err("must map source sheet UUIDs to explicit destination sheets and anchors"),
            Self::ClipboardLayers => Err("must map source layer UUIDs to destination layer UUIDs"),

            Self::ClipboardHierarchyObjects if clipboard::hierarchy_objects(Some(value)).is_some() => Ok(()),
            Self::ClipboardHierarchyObjects => Err("must be bounded unique sheet-symbol/label IDs"),
            Self::ClipboardText if value.as_str().is_some_and(|s| s.len() <= clipboard::MAX_BYTES) => Ok(()),
            Self::ReferencePolicy if matches!(value.as_str(), Some("renumber" | "preserve")) => Ok(()),
            Self::ClipboardText => Err("must be UTF-8 text of at most 8 MiB"),
            Self::ReferencePolicy => Err("must be renumber or preserve"),
            Self::ErcSeverities if erc::Severities::from_value(value).is_ok() => Ok(()),
            Self::ErcSeverities => Err("must map lone_global_label to ignore, warning or error"),
            Self::CreateBoard if value.is_boolean() => Ok(()),
            Self::CreateBoard => Err("must be a boolean"),
            Self::TextLayout => serde_json::from_value::<schematic::fields::Layout>(value.clone())
                .ok()
                .filter(|layout| {
                    schematic::fields::validate_layouts(
                        &std::collections::BTreeMap::from([("value".into(), layout.clone())]),
                        &schematic::fields::Metadata::default(),
                    )
                    .is_ok()
                })
                .map(|_| ())
                .ok_or("must contain a valid text appearance"),
            Self::UnconnectedPads
                if serde_json::from_value::<Vec<String>>(value.clone()).is_ok_and(|pads| {
                    pads.len() <= board::definition::MAX_PADS
                        && pads.iter().all(|pad| schematic::PinNumber::new(pad).is_some())
                        && pads.iter().collect::<std::collections::BTreeSet<_>>().len() == pads.len()
                }) =>
            {
                Ok(())
            }
            Self::UnconnectedPads => Err("must be distinct bounded pad identities"),
            Self::OptionalNativeId if value.is_null() || value.as_str().is_some_and(board::definition::valid_id) => Ok(()),
            Self::OptionalNativeId => Err("must be a native identity or null"),
            Self::NativeReference
                if value.is_null()
                    || serde_json::from_value::<library::parts::Reference>(value.clone()).is_ok_and(|reference| reference.validate().is_ok()) =>
            {
                Ok(())
            }
            Self::NativeReference => Err("must be an exact native reference or null"),
            Self::PartRequirements | Self::CompareRequirements
                if serde_json::from_value::<BTreeMap<String, library::parts::Requirement>>(value.clone())
                    .is_ok_and(|values| values.len() <= 64 && values.keys().all(|id| library::parts::field_id(id))) =>
            {
                Ok(())
            }
            Self::PartRequirements | Self::CompareRequirements => Err("must be at most 64 typed requirements keyed by category field ID"),
            Self::CompareCandidates
                if serde_json::from_value::<[library::sources::Key; 2]>(value.clone()).is_ok_and(|keys| {
                    keys.iter().all(|key| {
                        matches!(key.kind, library::sources::Kind::Part | library::sources::Kind::ManufacturerPart)
                            && library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: key.revision }
                                .validate()
                                .is_ok()
                    })
                }) =>
            {
                Ok(())
            }
            Self::CompareCandidates => Err("must be exactly two part or manufacturer_part keys"),
            Self::CompareFields
                if serde_json::from_value::<Vec<String>>(value.clone()).is_ok_and(|ids| {
                    ids.len() <= 64
                        && ids.iter().all(|id| library::parts::field_id(id))
                        && ids.iter().collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                }) =>
            {
                Ok(())
            }
            Self::CompareFields => Err("must be at most 64 distinct category field IDs"),
            Self::PartMetadata => serde_json::from_value::<schematic::fields::Metadata>(value.clone())
                .ok()
                .filter(|m| m.validate().is_ok())
                .map(|_| ())
                .ok_or("must contain valid component fields and attributes"),
            Self::SimulationSetup if value.is_object() => Ok(()),
            Self::SimulationSetup => Err("must be a Simulation configuration object"),
            Self::CommentId if value.as_str().is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()) => Ok(()),
            Self::CommentId => Err("must identify a review comment by UUID"),
            Self::CommentText => value.as_str().ok_or("must be a string").and_then(review_comments::check_text),
            Self::CommentAuthor => value.as_str().ok_or("must be a string").and_then(review_comments::check_author),
            Self::CommentObject if serde_json::from_value::<review_comments::Object>(value.clone()).is_ok() => Ok(()),
            Self::CommentObject => Err("must name one object, such as {\"symbol\":\"symbol-4\"} or {\"track\":\"<uuid>\"}"),
            Self::SimulationSource => serde_json::from_value::<Option<schematic::source::SourceSettings>>(value.clone())
                .map(|_| ())
                .map_err(|_| "must contain valid independent source settings or null"),
            Self::PartFieldEdits => part_instances::fields::validate_edits(value),
            // `check_params` reports a refusal of one update with its own number and part instance.
            Self::FootprintRevisionUpdates => library::sources::validate_footprint_revision_updates(value).map_err(|refusal| match refusal {
                library::sources::FootprintRevisionUpdatesRefusal::List(message) => message,
                library::sources::FootprintRevisionUpdatesRefusal::Update(_) => "must list valid reviewed updates",
            }),
            Self::ReferenceText => serde_json::from_value::<Option<board::reference::Text>>(value.clone())
                .ok()
                .filter(|text| text.as_ref().is_none_or(|text| text.validate().is_ok()))
                .map(|_| ())
                .ok_or("must be null or a nonempty local silkscreen appearance"),
            Self::ReferenceSettings => {
                board::reference::bulk::Settings::parse(value).map(|_| ()).map_err(|_| "must contain at least one valid reference text setting")
            }
            Self::ReferenceResets => {
                board::reference::bulk::Settings::parse_reset(value).map(|_| ()).map_err(|_| "must list each reference text setting to reset once")
            }
            Self::FieldLayouts => serde_json::from_value::<schematic::fields::Layouts>(value.clone())
                .ok()
                .filter(|m| m.len() <= 66)
                .map(|_| ())
                .ok_or("must contain a bounded field appearance map"),
            Self::DefinitionRevision if value.as_u64().is_some_and(|n| n > 0 && n <= u32::MAX as u64) => Ok(()),
            Self::DefinitionRevision => Err("must be a positive 32-bit native definition revision"),
            Self::LibraryDigest
                if value.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))) =>
            {
                Ok(())
            }
            Self::LibraryDigest => Err("must contain a lowercase SHA-256 content digest"),
            Self::LibrarySource if value.as_str().is_some_and(board::definition::valid_id) => Ok(()),
            Self::LifecyclePolicy if library::sources::lifecycle::Policy::from_value(value.clone()).is_ok() => Ok(()),
            Self::LifecyclePolicy => Err("must contain a valid exact lifecycle scheme and state mapping"),
            Self::LibraryDocuments | Self::CheckDocuments if library::sources::valid_documents_value(value) => Ok(()),
            Self::ProjectLibraryDraft if value.is_object() && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= library::sources::MAX_FILE_BYTES) => Ok(()),
            Self::ProjectLibraryDraft => Err("must contain a bounded project library draft"),
            Self::PartDraft
                if serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= library::sources::MAX_FILE_BYTES)
                    && serde_json::from_value::<part_authoring::Record>(value.clone()).is_ok() =>
            {
                Ok(())
            }
            Self::PartDraft => Err("must contain a bounded native part or manufacturer record"),
            Self::CategoryDraft
                if serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= library::sources::MAX_FILE_BYTES)
                    && serde_json::from_value::<library::parts::Category>(value.clone()).is_ok() =>
            {
                Ok(())
            }
            Self::CategoryDraft => Err("must contain a bounded native pcbcraft-category/1 record"),
            Self::AuthoringItem if serde_json::to_vec(value).is_ok_and(|bytes| authoring::Item::decode(&bytes).is_ok()) => Ok(()),
            Self::LibraryQuery if value.as_str().is_some_and(|s| s.len() <= 128) => Ok(()),
            Self::LibraryKind if matches!(value.as_str(), Some("symbol" | "footprint" | "category" | "part" | "manufacturer_part" | "model")) => {
                Ok(())
            }
            Self::CheckStage if value.is_string() && serde_json::from_value::<library::check::Stage>(value.clone()).is_ok() => Ok(()),
            Self::CheckStage => Err("must be edit, publish or place"),
            Self::CheckSeverities
                if value.as_object().is_some_and(|map| map.len() <= library::check::MAX_SEVERITY_OVERRIDES && map.values().all(Value::is_string))
                    && serde_json::from_value::<std::collections::BTreeMap<String, library::check::Severity>>(value.clone()).is_ok() =>
            {
                Ok(())
            }
            Self::CheckSeverities => Err("must map at most 64 rule IDs to error, warning or info"),
            Self::CheckPaste
                if value.is_object()
                    && serde_json::from_value::<library::check::PasteOptions>(value.clone()).is_ok_and(|options| options.validate().is_ok()) =>
            {
                Ok(())
            }
            Self::CheckPaste => Err("must contain valid paste check thresholds and bounded exposed_pads entries"),
            Self::LibraryQuantity if serde_json::from_value::<library::parts::Quantity>(value.clone()).is_ok() => Ok(()),
            Self::LibrarySource => Err("must be a portable source or library ID"),
            Self::LibraryDocuments | Self::CheckDocuments => Err("must contain bounded native path-to-text entries"),
            Self::PinRemaps => authoring::remap::decode(value).map(|_| ()).map_err(|_| "must contain 1 to 128 explicit valid pin correspondences"),
            Self::RemapBaseRevision => authoring::remap::Scalar::BaseRevision
                .parse(value)
                .map(|_| ())
                .map_err(|_| "must be a canonical decimal string from 1 through 4294967295"),
            Self::PinTableText if value.as_str().is_some_and(|text| text.len() <= authoring::pin_table::MAX_BYTES) => Ok(()),
            Self::PinTableText => Err("must be UTF-8 text of at most 262144 bytes"),
            Self::PinTableDelimiter if value.as_str().and_then(authoring::pin_table::Delimiter::parse).is_some() => Ok(()),
            Self::PinTableDelimiter => Err("must be auto, comma, tab or semicolon"),
            Self::PinTableMapping => authoring::pin_table::validate_mapping_value(value).map(|_| ()),
            Self::BsdlText if value.as_str().is_some_and(|text| text.len() <= authoring::pin_table::bsdl::MAX_BYTES) => Ok(()),
            Self::BsdlText => Err("must be UTF-8 text of at most 1048576 bytes"),
            Self::BsdlFootprints => authoring::pin_table::bsdl::validate_footprints_value(value).map(|_| ()),
            Self::LandPatternInput if board::land_pattern::deviation::validate_input_value(value).is_ok() => Ok(()),
            Self::LandPatternInput => Err("must contain valid IPC-7351 land pattern inputs"),
            Self::LandPatternTolerance if board::assembly_profile::integer(value).is_some_and(|n| n >= 0) => Ok(()),
            Self::LandPatternTolerance => Err("must be a non-negative integer nanometer tolerance"),
            Self::LandPatternFootprint if board::land_pattern::generate::validate_request_value(value).is_ok() => Ok(()),
            Self::LandPatternFootprint => Err("must contain a footprint id, name and optional body_length, reference_prefix and default_value"),
            Self::LandPatternPreset if board::land_pattern::presets::validate_request_value(value).is_ok() => Ok(()),
            Self::LandPatternPreset => Err("must contain a preset id, density, fabrication_tolerance_nm and placement_tolerance_nm"),
            Self::PartUnits if part_instances::units::valid_units(value) => Ok(()),
            Self::PartUnits => Err("must be \"all\" or 1 to 32 distinct unit IDs"),
            Self::UnitColumns if value.as_u64().is_some_and(|n| (1..=part_instances::units::MAX_PLACED_UNITS).contains(&n)) => Ok(()),
            Self::UnitColumns => Err("must be a whole number of columns from 1 through 32"),
            Self::UnitSpacing if value.as_i64().is_some_and(|n| (0..=part_instances::units::MAX_UNIT_SPACING_NM).contains(&n)) => Ok(()),
            Self::UnitSpacing => Err("must be a whole number of nanometers from 0 through 254000000"),
            Self::ModelMetadata if library::model_import::Metadata::parse(value).is_ok() => Ok(()),
            Self::ModelMetadata => Err("must contain name, license, redistribution and source, and optional id, up_axis and origin_offset"),
            Self::StepBase64 if value.as_str().is_some_and(|text| !text.is_empty() && text.len() <= library::model_import::MAX_TRANSPORT_BASE64) => {
                Ok(())
            }
            Self::StepBase64 => Err(
                "must be base64 of a STEP file of at most 8 MiB; import a larger file from a path with app.library_import_model in the desktop app",
            ),
            Self::FabricationPackage
                if value
                    .as_str()
                    .is_some_and(|text| !text.is_empty() && text.len() <= board::fabrication::review::connectivity::MAX_TRANSPORT_BASE64) =>
            {
                Ok(())
            }
            Self::FabricationPackage => Err("must be base64 of a fabrication ZIP of at most 8 MiB"),
            Self::FabricationFiles
                if value.as_array().is_some_and(|files| {
                    (1..=board::fabrication::review::connectivity::MAX_FILES).contains(&files.len())
                        && files.iter().all(|file| {
                            file.as_object().is_some_and(|file| {
                                file.len() == 2
                                    && file
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .is_some_and(|name| (1..=board::fabrication::review::connectivity::MAX_FILE_NAME).contains(&name.len()))
                                    && file.get("contents").is_some_and(Value::is_string)
                            })
                        })
                }) =>
            {
                Ok(())
            }
            Self::FabricationFiles => Err("must list 1 to 79 files, each an object with only name and contents text"),
            Self::AssemblyDrawingOrigin if matches!(value.as_str(), Some("board_origin" | "placement_origin")) => Ok(()),
            Self::AssemblyDrawingOrigin => Err("must be board_origin or placement_origin"),
            Self::OutputOriginPackageName
                if value.as_str().is_some_and(|name| !name.is_empty() && name.len() <= board::origin::check::MAX_OUTPUT_NAME) =>
            {
                Ok(())
            }
            Self::OutputOriginPackageName => Err("must be a non-empty name of at most 1024 bytes"),
            Self::OutputOriginList if board::origin::check::parse_outputs(value).is_ok() => Ok(()),
            Self::OutputOriginList => Err("must list 1 to 64 outputs, each with a non-empty name and optional frame metadata"),
            Self::AuthoringItem => Err("must contain a valid bounded native authoring item"),
            Self::LibraryQuery => Err("must contain at most 128 UTF-8 bytes"),
            Self::LibraryKind => Err("must be symbol, footprint, category, part, manufacturer_part or model"),
            Self::LibraryQuantity => Err("must name a supported physical quantity"),
            Self::DrawingPoints
                if value.as_array().is_some_and(|v| {
                    (1..=board::drawing::MAX_FILLED_POINTS).contains(&v.len()) && v.iter().all(|p| Self::Point.validate(p).is_ok())
                }) =>
            {
                Ok(())
            }
            Self::SplitLine
                if value.as_array().is_some_and(|v| {
                    (2..=board::zones::reshape::MAX_LINE_POINTS).contains(&v.len()) && v.iter().all(|p| Self::Point.validate(p).is_ok())
                }) =>
            {
                Ok(())
            }
            Self::DrawingArcs => {
                let Some(items) = value.as_array() else {
                    return Err("must contain at most 256 circular arc edge records");
                };
                if items.len() > board::drawing::MAX_POINTS {
                    return Err("must contain at most 256 circular arc edge records");
                }
                if !items.iter().all(|item| item.is_object() && item.get("center").is_some_and(|center| Self::Point.validate(center).is_ok())) {
                    return Err("must contain circular arc edge objects with valid centers");
                }
                serde_json::from_value::<Vec<board::drawing::DrawingArc>>(value.clone())
                    .map_err(|_| "must contain circular arc edge records")
                    .and_then(|arcs| {
                        if arcs.iter().all(|arc| arc.edge < board::drawing::MAX_POINTS && crate::wire::valid_point(&arc.center)) {
                            Ok(())
                        } else {
                            Err("must contain circular arc edges with valid indices and bounded centers")
                        }
                    })
            }
            Self::DrawingId | Self::TrackId | Self::ReferenceProfileId
                if value.as_str().is_some_and(|v| uuid::Uuid::parse_str(v).is_ok_and(|id| !id.is_nil())) =>
            {
                Ok(())
            }
            Self::Closed | Self::Locked if value.is_boolean() => Ok(()),
            Self::StitchGroupId if value.as_str().is_some_and(|v| uuid::Uuid::parse_str(v).is_ok_and(|id| !id.is_nil())) => Ok(()),
            Self::StitchGroupId => Err("must be a non-nil UUID"),
            Self::StitchPitch if value.as_i64().is_some_and(|n| (1..=board::stitch::MAX_STITCH_PITCH_NM).contains(&n)) => Ok(()),
            Self::StitchPitch => Err("must be a pitch from 1 to 100000000 nanometers"),
            Self::StitchZones => {
                let valid = value.as_array().is_some_and(|ids| {
                    (2..=board::zones::MAX_ZONES).contains(&ids.len())
                        && ids
                            .iter()
                            .filter_map(|v| uuid::Uuid::parse_str(v.as_str()?).ok())
                            .filter(|id| !id.is_nil())
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == ids.len()
                });
                valid.then_some(()).ok_or("must contain at least two distinct zones, up to 256 non-nil UUIDs")
            }
            Self::FenceTracks => {
                let valid = value.as_array().is_some_and(|ids| {
                    (1..=board::stitch::MAX_FENCE_LEGS).contains(&ids.len())
                        && ids
                            .iter()
                            .filter_map(|v| uuid::Uuid::parse_str(v.as_str()?).ok())
                            .filter(|id| !id.is_nil())
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == ids.len()
                });
                valid.then_some(()).ok_or("must contain 1 to 1024 unique non-nil track or arc UUIDs")
            }
            Self::FenceOffset if value.as_i64().is_some_and(|n| (1..=board::stitch::MAX_FENCE_OFFSET_NM).contains(&n)) => Ok(()),
            Self::FenceOffset => Err("must be an offset from 1 to 100000000 nanometers"),
            Self::FenceSides if matches!(value.as_str(), Some("both" | "left" | "right")) => Ok(()),
            Self::FenceSides => Err("must be both, left or right"),
            Self::DragMode => {
                if matches!(value.as_str(), Some("shove" | "shove_vias" | "walkaround" | "highlight")) {
                    Ok(())
                } else {
                    Err("must be shove, shove_vias, walkaround or highlight")
                }
            }
            Self::RouteMode => {
                if matches!(value.as_str(), Some("walkaround" | "shove" | "shove_vias" | "highlight")) {
                    Ok(())
                } else {
                    Err("must be walkaround, shove, shove_vias or highlight")
                }
            }
            Self::RouteFixed => {
                if board::route::valid_fixed(value) {
                    Ok(())
                } else {
                    Err("must contain bounded fixed route segments and vias")
                }
            }
            Self::RoutePosture if value.as_str().is_some_and(|name| board::route::Posture::NAMES.contains(&name)) => Ok(()),
            Self::RouteBudget if value.as_u64().is_some_and(|n| (1..=board::route::MAX_BUDGET as u64).contains(&n)) => Ok(()),
            Self::GlossScope if value.as_str().is_some_and(|name| board::track::gloss::SCOPE_NAMES.contains(&name)) => Ok(()),
            Self::GlossStrength if value.as_str().is_some_and(|name| board::track::gloss::Strength::NAMES.contains(&name)) => Ok(()),
            Self::TrackPath
                if value
                    .as_array()
                    .is_some_and(|v| (2..=board::track::MAX_PATH_POINTS).contains(&v.len()) && v.iter().all(|p| Self::Point.validate(p).is_ok())) =>
            {
                Ok(())
            }
            Self::BundleJoints if board::track::bundle_route::valid_joints(value) => Ok(()),
            Self::BundleStartIndices if board::track::bundle_route::valid_start_indices(value) => Ok(()),
            Self::PreviousRoute
                if value
                    .as_array()
                    .is_some_and(|v| v.len() <= board::track::MAX_PATH_POINTS && v.iter().all(|p| Self::Point.validate(p).is_ok())) =>
            {
                Ok(())
            }
            Self::TrackWidth if value.as_i64().is_some_and(|n| (board::track::MIN_WIDTH_NM..=board::track::MAX_WIDTH_NM).contains(&n)) => Ok(()),
            Self::TrackSegmentWidths
                if value.as_array().is_some_and(|values| {
                    (1..board::track::MAX_PATH_POINTS).contains(&values.len())
                        && values.iter().all(|width| board::track::segment_width(width).is_some())
                }) =>
            {
                Ok(())
            }
            Self::TrackIds
                if value.as_array().is_some_and(|ids| {
                    (1..=board::track::MAX_TRACKS).contains(&ids.len())
                        && ids.iter().all(|id| Self::DrawingId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                }) =>
            {
                Ok(())
            }
            Self::RetraceIds if board::track::retrace::valid_track_ids(value) => Ok(()),
            Self::RetraceTargets if value.as_array().is_some_and(|items| (1..=board::track::retrace::MAX_SELECTION).contains(&items.len()) && items.iter().all(|item| nets::ClassTarget::parse(item).is_ok())) => Ok(()),
            Self::RetraceReview if value.as_object().is_some_and(|items| items.len() <= board::track::retrace::MAX_SELECTION) => Ok(()),
            Self::RetraceWiden if board::track::retrace::valid_widen(value) => Ok(()),
            Self::RetraceScope if matches!(value.as_str(), Some("segment" | "whole_track")) => Ok(()),
            Self::BoardProperty if value.as_str().is_some_and(|name| board::track::property::NAMES.contains(&name)) => Ok(()),
            Self::BoardPropertyValue if board::track::property::valid_value(value) => Ok(()),
            Self::PropertyCap if value.as_u64().is_some_and(|n| n <= board::track::MAX_TRACKS as u64) => Ok(()),
            Self::LayerChanges
                if serde_json::from_value::<Vec<board::track::LayerChange>>(value.clone())
                    .is_ok_and(|changes| changes.len() <= board::track::MAX_PATH_POINTS) =>
            {
                Ok(())
            }
            Self::ViaDiameter
                if value.as_i64().is_some_and(|n| (board::track::MIN_VIA_DRILL_NM + 1..=board::track::MAX_VIA_DIAMETER_NM).contains(&n)) =>
            {
                Ok(())
            }
            Self::ViaDrill if value.as_i64().is_some_and(|n| (board::track::MIN_VIA_DRILL_NM..board::track::MAX_VIA_DIAMETER_NM).contains(&n)) => {
                Ok(())
            }
            Self::ZonePoints => {
                serde_json::from_value::<Vec<schematic::Point>>(value.clone()).map_err(|_| "must contain bounded zone vertices").and_then(|points| {
                    board::zones::validate_outline(&points).map_err(|_| "must contain 3–256 distinct vertices forming a simple bounded polygon that encloses at least 1 µm²")
                })
            }
            Self::ZoneMask => serde_json::from_value::<Vec<schematic::Point>>(value.clone()).map_err(|_| "must contain bounded zone vertices").and_then(|points| {
                board::zones::validate_simple_polygon(&points).map_err(|_| "must contain 3–256 distinct vertices forming a simple bounded polygon")
            }),
            Self::ZoneHoles => value
                .as_array()
                .filter(|holes| holes.len() <= board::zones::MAX_POINTS / 3)
                .ok_or("must contain bounded zone hole polygons")
                .and_then(|holes| holes.iter().try_for_each(|ring| Self::ZonePoints.validate(ring))),
            Self::RegionBounds => value
                .as_object()
                .filter(|object| object.len() == 2 && Self::Point.validate(&value["min"]).is_ok() && Self::Point.validate(&value["max"]).is_ok())
                .filter(|_| {
                    value["min"]["x_nm"].as_i64() <= value["max"]["x_nm"].as_i64() && value["min"]["y_nm"].as_i64() <= value["max"]["y_nm"].as_i64()
                })
                .map(|_| ())
                .ok_or("must be {min, max} bounded points with min no greater than max on each axis"),
            Self::RegionKinds => value
                .as_array()
                .filter(|kinds| {
                    !kinds.is_empty()
                        && kinds.iter().all(|kind| kind.as_str().is_some_and(|kind| board::region::KINDS.contains(&kind)))
                        && kinds.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == kinds.len()
                })
                .map(|_| ())
                .ok_or("must list unique kinds from footprints, pads, tracks, arcs, vias and zones"),
            Self::ConnectivityTarget => board::connectivity_selection::Target::parse(value).map(|_| ()),
            Self::MatchObject => [Self::DrawingId, Self::FootprintId]
                .iter()
                .any(|kind| kind.validate(value).is_ok())
                .then_some(())
                .ok_or("must be a track, arc or via UUID or a placed footprint ID"),
            Self::MatchProperties => value
                .as_array()
                .filter(|names| {
                    !names.is_empty()
                        && names.iter().all(|name| name.as_str().is_some_and(|name| board::matching_objects::Property::parse(name).is_some()))
                        && names.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == names.len()
                })
                .map(|_| ())
                .ok_or("must list unique properties from net, net_class, layer, width, diameter, drill, footprint, value and side"),
            Self::BusSelectionTarget => board::bus_selection::validate_target(value),
            Self::SheetKinds => value
                .as_array()
                .filter(|kinds| {
                    !kinds.is_empty()
                        && kinds.iter().all(|kind| kind.as_str().is_some_and(|kind| schematic::sheet_inspect::KINDS.contains(&kind)))
                        && kinds.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == kinds.len()
                })
                .map(|_| ())
                .ok_or("must list unique kinds from symbols, wires, junctions, net_labels, hierarchical_labels, sheet_symbols, buses, bus_entries and texts"),
            Self::PageOffset => {
                value.as_u64().filter(|n| *n <= u64::from(u32::MAX)).map(|_| ()).ok_or("must be a record offset from 0 to 4294967295")
            }
            Self::PageLimit => {
                value.as_u64().filter(|n| (1..=board::region::MAX_LIMIT).contains(n)).map(|_| ()).ok_or("must be a page size from 1 to 1000 records")
            }
            Self::PageBytes => value
                .as_u64()
                .filter(|n| (board::region::MIN_MAX_BYTES..=board::region::MAX_MAX_BYTES).contains(n))
                .map(|_| ())
                .ok_or("must be a page byte budget from 16000 to 1000000"),
            Self::ZoneIds => value
                .as_array()
                .filter(|ids| {
                    !ids.is_empty()
                        && ids.len() <= board::zones::MAX_ZONES
                        && ids.iter().all(|id| Self::DrawingId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                })
                .map(|_| ())
                .ok_or("must contain 1–256 unique non-nil zone UUIDs"),
            Self::ZoneLayers => value
                .as_array()
                .filter(|ids| {
                    !ids.is_empty()
                        && ids.len() <= board::zones::MAX_LAYERS
                        && ids.iter().all(|id| Self::DrawingId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                })
                .map(|_| ())
                .ok_or("must contain 1–64 unique non-nil copper layer UUIDs"),
            Self::ArcIds => value
                .as_array()
                .filter(|ids| {
                    let mut unique = std::collections::BTreeSet::new();
                    !ids.is_empty()
                        && ids.len() <= board::arc::MAX_ARCS
                        && ids.iter().all(|id| id.as_str().and_then(board::arc::parse_canonical_id).is_some_and(|uuid| unique.insert(uuid)))
                })
                .map(|_| ())
                .ok_or("must contain 1–4096 unique non-nil arc UUIDs"),
            Self::CornerRadius if value.as_i64().is_some_and(|n| (1..=board::round_corners::MAX_RADIUS_NM).contains(&n)) => Ok(()),
            Self::CornerRadius => Err("must be a whole radius from 1 to 100000000 nanometers"),
            Self::CornerRadiusWidths if value.as_f64().is_some_and(|k| k > 0. && k <= board::round_corners::MAX_RADIUS_WIDTHS) => Ok(()),
            Self::CornerRadiusWidths => Err("must be a number of track widths above 0 and at most 100"),
            Self::FillRegion => board::fill::inspect::parse_region(value).map(|_| ()),
            Self::FillPointLimit if value.as_u64().is_some_and(|n| (1..=board::fill::inspect::MAX_POINTS as u64).contains(&n)) => Ok(()),
            Self::FillPointLimit => Err("must be a whole number of boundary vertices from 1 to 65536"),
            Self::PageReferenceLimit if value.as_u64().and_then(|n| u8::try_from(n).ok()).is_some_and(|n| page_references::LIMITS.contains(&n)) => Ok(()),
            Self::PageReferenceLimit => Err("must be a whole number from 1 to 20"),
            Self::PrintStyle if value.as_str().and_then(schematic_pdf::PrintStyle::parse).is_some() => Ok(()),
            Self::PrintStyle => Err("must be monochrome or color"),
            Self::RouteQualityLimit if value.as_u64().is_some_and(|n| (1..=board::route_quality::MAX_LIMIT as u64).contains(&n)) => Ok(()),
            Self::RouteQualityLimit => Err("must be a whole number from 1 to 500"),
            Self::DrawingIds => value
                .as_array()
                .filter(|ids| {
                    !ids.is_empty()
                        && ids.len() <= board::drawing::MAX_ITEMS
                        && ids.iter().all(|id| Self::DrawingId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                })
                .map(|_| ())
                .ok_or("must contain 1–512 unique non-nil drawing UUIDs"),
            Self::OutlineLayerId if Self::DrawingId.validate(value).is_ok() => Ok(()),
            Self::OutlineLayerId => Err("must identify a Board Outline layer by non-nil UUID"),
            Self::ArcTracks => {
                if !value.as_array().is_some_and(|arcs| arcs.len() <= board::arc::MAX_ARCS) {
                    return Err("must contain at most 4096 exact circular arc records");
                }
                board::arc::parse_records(value)
                    .map_err(|_| "must contain exact circular arc records")
                    .and_then(|arcs| arcs.iter().try_for_each(|arc| arc.validate()).map_err(|_| "invalid circular arc geometry"))
            }
            Self::AnnotationOptions => annotation::options::parse(value).map(|_| ()).map_err(|_| "must contain valid annotation options"),
            Self::TeardropEdits => board::teardrop::Batch::parse(value)
                .map(|_| ())
                .map_err(|_| "must contain bounded add and remove lists with valid teardrop dimensions"),
            Self::MatchingMembers => board::matching_groups::validate_members_param(value),
            Self::MatchingReference => board::matching_groups::validate_reference_param(value),
            Self::MatchingMember => board::matching_groups::validate_member_param(value),
            Self::MatchingPairMember => board::matching_groups::validate_pair_member_param(value),
            Self::MatchingTolerance => board::matching_groups::validate_tolerance_param(value),
            Self::Finding if board::drc::waivers::valid_finding(value) => Ok(()),
            Self::Finding => Err("must be one waivable entry of a report's violations"),
            Self::MatchingPairSkew => board::matching_groups::validate_pair_skew_param(value),
            Self::ZoneOptions => serde_json::from_value::<board::zones::Options>(value.clone())
                .map_err(|_| "must contain complete zone options")
                .and_then(|options| options.validate().map_err(|_| "zone option values are out of range")),
            Self::OutlinePullback => value
                .as_i64()
                .filter(|n| (0..=board::zones::MAX_OUTLINE_PULLBACK_NM).contains(n))
                .map(|_| ())
                .ok_or("must be an integer from 0 to 100000000 nm"),
            Self::OutlineTie => {
                if value.is_null() {
                    Ok(())
                } else {
                    serde_json::from_value::<board::zones::OutlineTie>(value.clone())
                        .map_err(|_| "must be null or {pullback_nm}")
                        .and_then(|tie| tie.validate().map_err(|_| "pullback_nm must be from 0 to 100000000 nm"))
                }
            }
            Self::ClassRules => serde_json::from_value::<net_classes::Rules>(value.clone())
                .map_err(|_| "must contain supported integer-nanometre class rules")
                .and_then(|rules| net_classes::validate_rules(&rules).map_err(|_| "class dimensions are invalid or contradictory")),
            Self::ClassClearances => net_classes::parse_clearances(value)
                .map(|_| ())
                .map_err(|_| "must map unique non-nil class UUIDs to supported integer-nanometre clearances"),
            Self::ClassThermal => {
                net_classes::parse_thermal(value).map(|_| ()).map_err(|_| "must contain a connection and thermal lengths a zone accepts")
            }
            Self::ClassSet => net_classes::parse_set(value).map(|_| ()).map_err(|_| "must contain a bounded set of unique non-nil class UUIDs"),
            Self::IntentVersion if value.as_u64() == Some(u64::from(nets::intent::CONTRACT_VERSION)) => Ok(()),
            Self::IntentVersion => Err("requires authored electrical intent version 1"),
            Self::IntentTarget => nets::intent::validate_target(value),
            Self::AuthoredIntent => nets::intent::validate_intent(value),
            Self::CurrentAmpere => board::power::validate_current(value),
            Self::DropLoads => board::power::validate_loads(value),
            Self::DropLimitVolt => board::power::validate_drop_limit(value),
            Self::PlacementReportLimit => board::placement_report::validate_limit(value),
            Self::TemperatureKelvin => board::power::validate_temperature(value),
            Self::ClassAssignments => {
                nets::parse_class_assignments(value).map(|_| ()).map_err(|_| "must contain 1–4096 complete target/classes entries")
            }
            Self::PartGroupAssignments => {
                part_groups::parse_assignments(value).map(|_| ()).map_err(|_| "must contain 1–4096 complete part_instance/groups entries")
            }
            Self::CapacityMethod => board::power::chart::validate(value),
            Self::ImpedanceSection => board::impedance::validate_section(value),
            Self::ImpedanceCover => board::impedance::validate_cover(value),
            Self::ImpedanceTarget => board::impedance::validate_target(value),
            Self::ImpedanceErrorBound => board::impedance::validate_error_bound(value),
            Self::RoutedImpedanceMode => board::impedance::validate_routed_mode(value),
            Self::RoutedCouplingSearch => board::impedance::validate_coupling_search(value),
            Self::RoutedGroupLimit => board::impedance::validate_group_limit(value),
            Self::ClassTarget => nets::ClassTarget::parse(value)
                .map(|_| ())
                .map_err(|_| "must contain a scoped persistent net address or current typed derived anchor"),
            Self::PairId => value
                .as_str()
                .filter(|text| text.len() == 36)
                .and_then(|text| uuid::Uuid::parse_str(text).ok())
                .filter(|id| !id.is_nil())
                .map(|_| ())
                .ok_or("must identify a record by a non-nil hyphenated UUID"),
            // PairValidation checks authored text in the shared preparation job.
            Self::PairName if value.is_string() => Ok(()),
            Self::PairName => Err("must be a pair name string"),
            Self::PairRevision if value.as_u64().is_some() => Ok(()),
            Self::PairRevision => Err("must be an unsigned 64-bit JSON integer token without a fraction or exponent"),
            Self::PairSuffix if value.as_str().is_some_and(nets::valid_pair_suffix_text) => Ok(()),
            Self::PairSuffix => Err("must be a trimmed, nonempty, control-free suffix of 1–32 characters"),
            Self::NetAppearance => nets::validate_appearance_patch(value),
            Self::NetPropertyTargets => nets::validate_property_targets(value),
            Self::NetPropertyChanges => nets::validate_property_changes(value),
            Self::ClassId => serde_json::from_value::<uuid::Uuid>(value.clone())
                .ok()
                .filter(|id| !id.is_nil())
                .map(|_| ())
                .ok_or("must identify a class by non-nil UUID"),
            Self::DirectiveProject => serde_json::from_value::<uuid::Uuid>(value.clone()).ok().filter(|id| !id.is_nil()).map(|_| ()).ok_or("must identify the project by non-nil UUID"),
            Self::SchematicDirectives => serde_json::from_value::<Vec<directives::Directive>>(value.clone()).ok().filter(|list| list.len() <= directives::MAX_DIRECTIVES).map(|_| ()).ok_or("must list schematic directives"),
            Self::DesignRuleDraft => design_rules::parse_draft(value).map(|_| ()).map_err(|_| "must contain a complete design rule definition"),
            Self::DesignRuleQuery => design_rules::parse_query(value).map(|_| ()).map_err(|_| "must identify a board, optional net, kind and mode"),
            Self::DesignRuleId => serde_json::from_value::<uuid::Uuid>(value.clone())
                .ok()
                .filter(|id| !id.is_nil())
                .map(|_| ())
                .ok_or("must identify a design rule by non-nil UUID"),
            Self::BoardRules if value.is_null() => Ok(()),
            Self::BoardRules => board::rules::command_values(value).map(|_| ()),
            Self::ImpedanceTopology if value.is_string() && board::impedance::Topology::deserialize(value).is_ok() => Ok(()),
            Self::ImpedanceTopology => Err("must name a transmission-line topology"),
            Self::ImpedanceMode if value.is_string() && board::impedance::CalculationMode::deserialize(value).is_ok() => Ok(()),
            Self::ImpedanceMode => Err("must be forward, inverse_width or inverse_gap"),
            Self::ImpedanceSignalLayer if value.as_str().is_some_and(|v| uuid::Uuid::parse_str(v).is_ok_and(|id| !id.is_nil())) => Ok(()),
            Self::ImpedanceSignalLayer => Err("must identify a signal copper layer by non-nil UUID"),
            Self::ImpedanceReferenceLayers => value
                .as_array()
                .filter(|ids| (1..=2).contains(&ids.len()))
                .and_then(|ids| {
                    ids.iter()
                        .map(|item| {
                            let text = item.as_str()?;
                            let id = uuid::Uuid::parse_str(text).ok()?;
                            (!id.is_nil() && id.hyphenated().to_string() == text).then_some(id)
                        })
                        .collect::<Option<Vec<_>>>()
                })
                .filter(|ids| ids.len() == 1 || ids[0] != ids[1])
                .map(|_| ())
                .ok_or("must contain one or two distinct canonical non-nil reference layer UUIDs"),
            Self::ImpedanceLength if value.as_i64().is_some_and(|n| (1..=MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::ImpedanceLength => Err("must be a positive length within the board coordinate range"),
            Self::ImpedanceTargetMilliohm => value.as_u64().filter(|target| *target > 0).map(|_| ()).ok_or("must be a positive integer in milliohms"),
            Self::ImpedanceCrossSection => board::impedance::check_cross_section_param(value),
            Self::ImpedanceCoverHeight if value.as_i64().is_some_and(|n| (1..=100_000_000).contains(&n)) => Ok(()),
            Self::ImpedanceCoverHeight => Err("must be a positive whole number of nanometers, at most 100 mm"),
            Self::ImpedanceCoverDk if value.as_u64().is_some_and(|dk| dk > 1_000_000 && dk <= 1_000_000_000) => Ok(()),
            Self::ImpedanceCoverDk => Err("must be above 1 and at most 1000, in whole millionths"),
            Self::ImpedanceSelector => {
                board::impedance::check_selector_shape(value)?;
                board::impedance::DielectricSelector::deserialize(value).map(|_| ()).map_err(|_| "must be a dielectric report selector object")
            }
            Self::HoleSpacing if serde_json::from_value::<board::rules::HoleSpacing>(value.clone()).is_ok_and(|s| s.validate().is_ok()) => Ok(()),
            Self::HoleSpacing => Err("must be an object of optional hole_to_hole_nm and hole_to_copper_nm lengths"),
            Self::SolderMask
                if value.is_object() && serde_json::from_value::<board::rules::SolderMask>(value.clone()).is_ok_and(|s| s.validate().is_ok()) =>
            {
                Ok(())
            }
            Self::SolderMask => Err("must be an object with an optional min_mask_sliver_nm length"),
            Self::FabricationProfile if value.is_object() => Ok(()),
            Self::FabricationProfile => Err("must be a fabrication profile document"),
            Self::RuleSet if value.is_object() => Ok(()),
            Self::RuleSet => Err("must be a rule set document"),
            Self::RuleCsv if value.as_str().is_some_and(|s| s.len() <= rule_set::MAX_BYTES) => Ok(()),
            Self::RuleCsv => Err("must be UTF-8 CSV text of at most 1 MiB"),
            Self::ParallelRuns if board::rules::parse_parallel_runs(value).is_ok() => Ok(()),
            Self::ParallelRuns => Err("must list at most 64 different limits, each with two classes (UUID or null), layers, gap_nm and length_nm"),
            Self::ParallelRunNets => match value.as_array() {
                Some(items) if items.len() == 2 => {
                    for item in items {
                        nets::ClassTarget::parse(item).map_err(|_| "each entry must be a scoped persistent net or current derived anchor")?;
                    }
                    Ok(())
                }
                _ => Err("must list exactly two scoped net targets"),
            },
            Self::PlacementOrigin if board::origin::parse(value).is_ok() => Ok(()),
            Self::DxfLayers => {
                let layers = value.as_array().filter(|layers| layers.len() <= board::setup::MAX_LAYERS);
                let canonical = |layer: &Value| layer.as_str().and_then(board::arc::parse_canonical_id);
                let ids = layers.and_then(|layers| layers.iter().map(canonical).collect::<Option<std::collections::BTreeSet<_>>>());
                if ids.zip(layers).is_some_and(|(ids, layers)| ids.len() == layers.len()) {
                    Ok(())
                } else {
                    Err("must be a list of distinct layer UUIDs in lowercase")
                }
            }
            Self::DxfUnits if serde_json::from_value::<board::dxf::Unit>(value.clone()).is_ok() => Ok(()),
            Self::DxfUnits => Err("must be mm or inch"),
            Self::PlacementOrigin => Err("must be a board_zero, outline_lower_left or in-range point origin, or null to reset"),
            Self::PlacedPadProperties => board::padstack::check_properties(value).map_err(|_| "must contain valid pad properties or null"),
            Self::PhysicalPadId if value.as_str().and_then(schematic::PinNumber::new).is_some() => Ok(()),
            Self::PhysicalPadId => Err("must identify a physical pad"),
            Self::TestPointTarget if board::test_points::valid_target(value) => Ok(()),
            Self::TestPointTarget => Err("must identify one placed pad or via"),
            Self::TestPointPurpose if serde_json::from_value::<board::test_points::Purpose>(value.clone()).is_ok() => Ok(()),
            Self::TestPointPurpose => Err("must be assembly or fabrication"),
            Self::TestPointSides if serde_json::from_value::<Option<board::test_points::Sides>>(value.clone()).is_ok() => Ok(()),
            Self::TestPointSides => Err("must be top, bottom, both or null"),
            Self::NonNegativeMillimeters
                if value.as_f64().is_some_and(|n| n.is_finite() && (0.0..=board::test_point_report::MAX_PARAM_VALUE).contains(&n)) =>
            {
                Ok(())
            }
            Self::NonNegativeMillimeters => Err("must be a finite non-negative number up to 1000000"),
            Self::PositiveNumber if value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0 && n <= board::test_point_report::MAX_PARAM_VALUE) => {
                Ok(())
            }
            Self::PositiveNumber => Err("must be a finite positive number up to 1000000"),
            Self::TestPointFace if matches!(value.as_str(), Some("top" | "bottom")) => Ok(()),
            Self::TestPointFace => Err("must be top or bottom"),
            Self::TestPointCount if value.as_u64().is_some_and(|count| (1..=board::test_points::choose::MAX_PER_NET).contains(&count)) => Ok(()),
            Self::TestPointCount => Err("must be a whole number from 1 to 100"),
            Self::ViaProtection if value.is_null() || value.as_str().and_then(board::via_protection::ViaProtection::parse).is_some() => Ok(()),
            Self::ViaProtection => Err("must be open, tented_top, tented_bottom, tented, plugged, filled, filled_capped or null"),
            Self::ViaSpan if board::via_span::parse_ends(value).is_some() => Ok(()),
            Self::ViaSpan => Err("must be an object with the start and end copper layer UUIDs"),
            Self::ViaSpanOrThrough if value.is_null() || board::via_span::parse_ends(value).is_some() => Ok(()),
            Self::ViaSpanOrThrough => Err("must be an object with the start and end copper layer UUIDs, or null"),
            Self::OutputRecipeId if serde_json::from_value::<uuid::Uuid>(value.clone()).is_ok_and(|id| !id.is_nil()) => Ok(()),
            Self::OutputRecipeId => Err("must identify an output recipe by non-nil UUID"),
            Self::VariantId if serde_json::from_value::<uuid::Uuid>(value.clone()).is_ok_and(|id| !id.is_nil()) => Ok(()),
            Self::VariantId => Err("must identify an assembly variant by non-nil UUID"),
            Self::VariantSelection if value.is_null() || serde_json::from_value::<uuid::Uuid>(value.clone()).is_ok_and(|id| !id.is_nil()) => Ok(()),
            Self::VariantSelection => Err("must be an assembly variant UUID, or null for Base"),
            Self::BomFormat if value.as_str().is_some_and(|format| board::assembly::bom::FORMATS.contains(&format)) => Ok(()),
            Self::BomFormat => Err("must be csv, tsv, xlsx or html"),
            Self::StatisticsFormat if value.as_str().is_some_and(|format| board::statistics::FORMATS.contains(&format)) => Ok(()),
            Self::StatisticsFormat => Err("must be csv or json"),
            Self::ArchiveFormat if value.as_str().is_some_and(|format| board::fabrication::ARCHIVE_FORMATS.contains(&format)) => Ok(()),
            Self::ArchiveFormat => Err("must be zip"),
            Self::LaminateDensity if value.as_i64().is_some_and(|density| board::mass::LAMINATE_DENSITIES.contains(&density)) => Ok(()),
            Self::LaminateDensity => Err("must be a density from 100 to 10000 kg/m³"),
            Self::VariantPopulation
                if value.as_object().is_some_and(|choices| {
                    !choices.is_empty()
                        && choices.iter().all(|(component, fitted)| {
                            (fitted.is_null() || fitted.is_boolean()) && schematic::wiring::parse_id(component, "component-").is_some()
                        })
                }) =>
            {
                Ok(())
            }
            Self::VariantPopulation => Err("must map one or more component IDs to true, false or null"),
            Self::VariantOverrides
                if value.as_object().is_some_and(|parts| {
                    (1..=MAX_SYMBOLS).contains(&parts.len())
                        && parts.iter().all(|(component, fields)| {
                            schematic::wiring::parse_id(component, "component-").is_some()
                                && (fields.is_null()
                                    || fields.as_object().is_some_and(|fields| {
                                        fields.len() <= board::assembly::variants::MAX_OVERRIDES
                                            && fields
                                                .values()
                                                .all(|text| text.is_null() || text.as_str().is_some_and(|text| text.chars().count() <= 2048))
                                    }))
                        })
                }) =>
            {
                Ok(())
            }
            Self::VariantOverrides => Err("must map one or more component IDs to null or an object of field IDs to text or null"),
            Self::ComponentId if value.as_str().is_some_and(|id| schematic::wiring::parse_id(id, "component-").is_some()) => Ok(()),
            Self::ComponentId => Err("must be a component ID such as component-1"),
            Self::VariantSubstitute if value.is_null() => Ok(()),
            Self::VariantSubstitute => {
                let Some(fields) = value.as_object() else { return Err("must be null or an object naming the substitute part") };
                let known = ["library", "definition", "definition_revision", "definition_digest", "package", "manufacturer", "manufacturer_digest"];
                if fields.keys().any(|key| !known.contains(&key.as_str())) {
                    return Err("takes library, definition, definition_revision, definition_digest, package, manufacturer and manufacturer_digest");
                }
                for (key, kind) in [
                    ("library", Self::LibrarySource),
                    ("definition", Self::LibrarySource),
                    ("definition_revision", Self::DefinitionRevision),
                    ("definition_digest", Self::LibraryDigest),
                ] {
                    let field = fields.get(key).ok_or("needs library, definition, definition_revision and definition_digest")?;
                    kind.validate(field)?;
                }
                for (key, kind) in
                    [("package", Self::LibrarySource), ("manufacturer", Self::NativeReference), ("manufacturer_digest", Self::LibraryDigest)]
                {
                    if let Some(field) = fields.get(key) {
                        kind.validate(field)?;
                    }
                }
                if fields.get("manufacturer").is_some_and(|record| !record.is_null()) && !fields.contains_key("manufacturer_digest") {
                    return Err("needs manufacturer_digest with a manufacturer record");
                }
                Ok(())
            }
            Self::ModelStorageMode if matches!(value.as_str(), Some("link" | "embed")) => Ok(()),
            Self::ModelStorageMode => Err("must be link or embed"),
            Self::ModelStorageChoices if valid_model_choices(value) => Ok(()),
            Self::ModelStorageChoices => Err("must list one or more exact model records, each with mode link, embed or null"),
            Self::OutputRecipeContent if board::output_recipe::valid_content(value) => Ok(()),
            Self::OutputRecipeContent => Err("must be valid output recipe content or null"),
            Self::PlacementColumns if board::assembly::valid_placement_columns(value) => Ok(()),
            Self::PlacementColumns => Err("must be 1-8 unique placement columns with distinct trimmed titles"),
            Self::AssemblyProfileId if serde_json::from_value::<uuid::Uuid>(value.clone()).is_ok_and(|id| !id.is_nil()) => Ok(()),
            Self::AssemblyProfileId => Err("must identify an assembly profile by non-nil UUID"),
            Self::AssemblyProfile if board::assembly_profile::valid_profile(value) => Ok(()),
            Self::AssemblyProfile => {
                Err("must be immutable profile content with a revision, name, provenance and valid corrections, or null to remove the profile")
            }
            Self::AssemblyProfileRevision
                if value.is_null() || board::assembly_profile::integer(value).is_some_and(|n| n > 0 && n <= u32::MAX as i64) =>
            {
                Ok(())
            }
            Self::AssemblyProfileRevision => Err("must be a positive content revision or null"),
            Self::RuleLength if value.as_i64().is_some_and(|n| (0..=MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::RuleLength => Err("must be a length from 0 to the board coordinate range"),
            Self::HoleDrillMin if value.as_i64().is_some_and(|n| (0..=board::rules::MAX_HOLE_DRILL_NM).contains(&n)) => Ok(()),
            Self::HoleDrillMin => Err("must be a hole drill minimum from 0 to 100000000 nanometers"),
            Self::HoleDrillMax if value.as_i64().is_some_and(|n| (1..=board::rules::MAX_HOLE_DRILL_NM).contains(&n)) => Ok(()),
            Self::HoleDrillMax => Err("must be a hole drill maximum from 1 to 100000000 nanometers"),
            Self::HeightArea => board::height::validate_area(value),
            Self::InstalledHeights => board::height::validate_heights(value),
            Self::CopperGap if value.as_i64().is_some_and(|n| (1..=MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::CopperGap => Err("must be a length above 0, within the board coordinate range; the tracks may not touch"),
            Self::FindingSeverities => board::drc::parse_severities(value).map(drop),
            Self::FindingKinds => board::drc::parse_kinds(value).map(drop),
            Self::FindingNets => board::drc::parse_nets(value).map(drop),
            Self::FindingOffset if value.as_u64().is_some_and(|n| n <= board::drc::MAX_PAGE_OFFSET) => Ok(()),
            Self::FindingOffset => {
                Err("must be an integer finding offset from 0 to 9000; read later findings with after set to the report's next cursor")
            }
            Self::FindingLimit if value.as_u64().is_some_and(|n| (1..=board::drc::MAX_LISTED as u64).contains(&n)) => Ok(()),
            Self::FindingLimit => Err("must be an integer page size from 1 to 1000"),
            Self::FindingFingerprint if value.as_str().and_then(board::drc::Fingerprint::parse).is_some() => Ok(()),
            Self::FindingFingerprint => Err("must be the 32 lowercase hex digits of an earlier report's fingerprint"),
            Self::FindingCursor if value.as_str().and_then(board::drc::Cursor::parse).is_some() => Ok(()),
            Self::FindingCursor => Err("must be a compatible next cursor; restart without after"),
            Self::BoardSide if matches!(value.as_str(), Some("front" | "back")) => Ok(()),
            Self::BoardSide => Err("must be front or back"),
            Self::ViaMoves => {
                board::track::replacements::via_moves(value).map(drop).map_err(|_| "must list distinct through vias and bounded positions")
            }
            Self::TrackReplacements => {
                board::track::replacements::parse(value).map(drop).map_err(|_| "must list unique track UUIDs with bounded replacement paths")
            }
            Self::TrackEnds
                if value.as_array().is_some_and(|items| {
                    !items.is_empty()
                        && items.len() <= board::track::MAX_TRACKS
                        && items.iter().all(|item| {
                            item.is_object()
                                && Self::Point.validate(&item["start"]).is_ok()
                                && Self::Point.validate(&item["end"]).is_ok()
                                && Self::DrawingId.validate(&item["track"]).is_ok()
                                && item.get("bends").is_none_or(|value| {
                                    value.as_array().is_some_and(|points| {
                                        points.len() <= board::track::MAX_PATH_POINTS - 2
                                            && points.iter().all(|point| Self::Point.validate(point).is_ok())
                                    })
                                })
                        })
                }) =>
            {
                Ok(())
            }
            Self::TrackEnds if value.as_array().is_some_and(|items| items.len() > board::track::MAX_TRACKS) => Err("must list at most 65536 tracks"),
            Self::TrackEnds => Err("must list tracks with a UUID and bounded start and end points"),
            Self::AlignMode if value.as_str().and_then(AlignMode::parse).is_some() => Ok(()),
            Self::AlignMode => Err("must be an alignment mode"),
            Self::MeanderSide if value.as_str().is_some_and(|side| board::track::meander::Side::ALL.contains(&side)) => Ok(()),
            Self::MeanderSide => Err("must be left, right or both"),
            Self::MeanderLayout if value.as_str().is_some_and(|layout| board::track::meander::Layout::ALL.contains(&layout)) => Ok(()),
            Self::MeanderLayout => Err("must be spread or packed"),
            Self::PairConverge if value.as_str().is_some_and(|at| board::track::PAIR_CONVERGE.contains(&at)) => Ok(()),
            Self::PairConverge => Err("must be pads or pair"),
            Self::PlacementDirection if value.as_str().is_some_and(|name| board::near::DIRECTIONS.contains(&name)) => Ok(()),
            Self::PlacementDirection => Err("must be auto, left, right, above or below"),
            Self::FootprintPitch if value.as_i64().is_some_and(|n| (1..=board::transform::MAX_FOOTPRINT_PITCH_NM).contains(&n)) => Ok(()),
            Self::CircleRadius => board::transform::circle::validate_radius(value),
            Self::CircleStart => board::transform::circle::validate_angle(value, 0),
            Self::CircleStep => board::transform::circle::validate_angle(value, 1),
            Self::CircleFacing if serde_json::from_value::<board::transform::circle::Facing>(value.clone()).is_ok() => Ok(()),
            Self::CircleFacing => Err("must be keep, center or outward"),
            Self::CircleOrder if serde_json::from_value::<board::transform::circle::Order>(value.clone()).is_ok() => Ok(()),
            Self::CircleOrder => Err("must be given, reference or current"),
            Self::ArrayFootprintIds if board::transform::array::valid_footprint_ids(value) => Ok(()),
            Self::ArrayFootprintIds => Err("must list 1 to 64 unique placed footprint IDs"),
            Self::FootprintArrayKind if board::transform::array::valid_kind(value) => Ok(()),
            Self::FootprintArrayKind => Err("must be grid or circular"),
            Self::ArrayCoordinateFrame if board::transform::array::valid_coordinate_frame(value) => Ok(()),
            Self::ArrayCoordinateFrame => Err("must be board_zero or placement_origin"),
            Self::ArrayGridAxis if board::transform::array::valid_grid_axis(value) => Ok(()),
            Self::ArrayGridAxis => Err("must be an integer from 1 to 256"),
            Self::ArrayPitch if board::transform::array::valid_pitch(value) => Ok(()),
            Self::ArrayPitch => Err("must be an integer nanometer pitch within board coordinate span"),
            Self::ArrayGridAnchor if board::transform::array::valid_grid_anchor(value) => Ok(()),
            Self::ArrayGridAnchor => Err("must be top_left, top_right, bottom_left or bottom_right"),
            Self::ArrayCircularCount if board::transform::array::valid_circular_count(value) => Ok(()),
            Self::ArrayCircularCount => Err("must be an integer from 2 to 256"),
            Self::FootprintPitch => Err("requires pitch_nm to be a positive whole number of nanometers within the maximum placement span"),
            Self::SymbolIds
                if value.as_array().is_some_and(|ids| {
                    !ids.is_empty()
                        && ids.len() <= MAX_SYMBOLS
                        && ids.iter().all(|id| Self::SymbolId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                }) =>
            {
                Ok(())
            }
            Self::SymbolIds => Err("must list unique placed symbol IDs"),
            Self::SymbolAxis if value.as_str().and_then(schematic::align::Axis::parse).is_some() => Ok(()),
            Self::SymbolAxis => Err("must be x or y"),
            Self::SymbolAlignAnchor if value.as_str().is_some_and(|name| schematic::align::ALIGN_ANCHORS.contains(&name)) => Ok(()),
            Self::SymbolAlignAnchor => Err("must be first, last, min, max or center"),
            Self::SymbolDistributeAnchor if value.as_str().is_some_and(|name| schematic::align::DISTRIBUTE_ANCHORS.contains(&name)) => Ok(()),
            Self::SymbolDistributeAnchor => Err("must be min, max or center"),
            Self::SymbolPitch if value.as_i64().is_some_and(|n| (1..=2 * MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::SymbolPitch => Err("must be a positive whole number of nanometers within twice the schematic coordinate bounds"),
            Self::SymbolSpan if value.as_i64().is_some_and(|n| (0..=2 * MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::SymbolSpan => Err("must be a whole number of nanometers from zero to twice the schematic coordinate bounds"),
            Self::SchematicGrid if value.as_i64().is_some_and(|n| (schematic::align::MIN_GRID_NM..=schematic::align::MAX_GRID_NM).contains(&n)) => {
                Ok(())
            }
            Self::SchematicGrid => Err("must be a whole number of nanometers from 10,000 to 25,400,000 (1000 mil), the editor's grid range"),
            Self::BlockLayoutTargets => board::replication::layout::validate_targets(value),
            Self::BlockLayoutItems => board::replication::layout::validate_items(value),
            Self::LayerChanges => Err("must contain layer changes with a vertex index and a copper layer UUID"),
            Self::ViaDiameter => Err("must be a via pad diameter from 50001 to 10000000 nanometers"),
            Self::ViaDrill => Err("must be a via drill from 50000 to 9999999 nanometers"),
            Self::ViaArrayCount if value.as_u64().is_some_and(|n| (2..=board::track::MAX_VIAS as u64).contains(&n)) => Ok(()),
            Self::ViaArrayCount => Err("must be a whole number from 2 through the board via limit"),
            Self::ViaArrayRadius if value.as_i64().is_some_and(|n| (1..=MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::ViaArrayRadius => Err("must be a positive whole number of nanometers within the board coordinate range"),
            Self::TrackPath => Err("must contain 2–256 bounded vertices"),
            Self::BundleJoints => Err("must list 2 to 32 different pads, vias or track ends"),
            Self::BundleStartIndices => Err("must list 1 to 32 different indices of entries in starts, counted from 0"),
            Self::PreviousRoute => Err("must contain at most 256 bounded vertices"),
            Self::TrackWidth => Err("must be a track width from 10000 to 10000000 nanometers"),
            Self::TrackSegmentWidths => Err("must contain 1–255 track widths from 10000 to 10000000 nanometers"),
            Self::TrackIds if value.as_array().is_some_and(|ids| ids.len() > board::track::MAX_TRACKS) => Err("must list at most 65536 IDs"),
            Self::TrackIds => Err("must contain unique non-nil track UUIDs"),
            Self::BoardProperty => Err("must be width_nm, diameter_nm, drill_nm or locked"),
            Self::BoardPropertyValue => Err("must be a size from 10000 to 10000000 nanometers, or true or false"),
            Self::PropertyCap => Err("must be an integer from 0 to 65536"),
            Self::DrawingPoints => Err("must contain 1–2048 bounded vertices"),
            Self::SplitLine => Err("must contain 2–64 bounded vertices"),
            Self::BoardDrawingText => {
                serde_json::from_value::<board::drawing::Text>(value.clone()).map(|_| ()).map_err(|_| "must contain board text metrics")
            }
            Self::BoardDrawingCode => serde_json::from_value::<board::drawing::code::Code>(value.clone())
                .map(|_| ())
                .map_err(|_| "must contain a code's symbology, content and module_nm, with supported settings"),
            Self::DrawingId => Err("must identify a drawing or layer by non-nil UUID"),
            Self::OutlineCornerStyle if value.as_str().and_then(board::drawing::CornerStyle::parse).is_some() => Ok(()),
            Self::OutlineCornerStyle => Err("must be a supported corner style (chamfer, round or fillet)"),
            Self::CircularRoutePrefix => {
                if !value.is_object() || ["board", "expected_revision", "dry_run", "remove_loops", "remove_vias", "round_joints"].iter().any(|name| value.get(name).is_some()) {
                    return Err("must be an ordinary route prefix scoped by the outer board and revision");
                }
                {
                    let mut checked = value.clone();
                    checked["expected_revision"] = json!(1);
                    let route = command(ADD_TRACKS).ok_or("ordinary routing is unavailable")?;
                    check_params(route, &checked).map_err(|_| "must contain valid ordinary route parameters")
                }
            }
            Self::CircularGuide => serde_json::from_value::<board::circular_guide::Address>(value.clone())
                .ok()
                .filter(board::circular_guide::Address::valid)
                .ok_or(())
                .map(|_| ())
                .map_err(|_| "must address a circular guide as {kind: drawing, drawing: non-nil UUID} or {kind: hole/artwork, footprint: ID, index: revision-local index}"),
            Self::OutlineCornerSize if value.as_i64().is_some_and(|n| (1..=crate::schematic::MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::OutlineCornerSize => Err("must be a positive integer in nanometers within board coordinate bounds"),
            Self::OutlineDimension if value.as_str().and_then(board::drawing::dimensions::DimensionKind::parse).is_some() => Ok(()),
            Self::OutlineDimension => Err("must be edge_length, width, height or corner"),
            Self::OutlineDimensionAnchor if value.as_str().and_then(board::drawing::dimensions::Anchor::parse).is_some() => Ok(()),
            Self::OutlineDimensionAnchor => Err("must be start or end"),
            Self::OutlineDimensionLength if value.as_i64().is_some_and(|n| (1..=board::drawing::dimensions::MAX_DIMENSION_NM).contains(&n)) => Ok(()),
            Self::OutlineDimensionLength => Err("must be a positive integer in nanometers within the board coordinate span"),
            Self::OutlineVertexIndex if value.as_u64().is_some_and(|n| n < board::drawing::MAX_FILLED_POINTS as u64) => Ok(()),
            Self::OutlineVertexIndex => Err("must be a 0-based edge or corner index"),
            Self::OutlineCorners => value
                .as_array()
                .filter(|indices| {
                    !indices.is_empty()
                        && indices.len() <= board::drawing::MAX_FILLED_POINTS
                        && indices.iter().all(|item| item.as_u64().is_some_and(|index| index < board::drawing::MAX_FILLED_POINTS as u64))
                        && indices.iter().filter_map(Value::as_u64).collect::<std::collections::BTreeSet<_>>().len() == indices.len()
                })
                .map(|_| ())
                .ok_or("must contain 1–2048 unique non-negative corner vertex indices"),
            Self::TrackId => Err("must identify a straight track by non-nil UUID"),
            Self::ReferenceProfileId => Err("must identify a reference profile by non-nil UUID"),
            Self::Closed | Self::Locked => Err("must be a boolean"),
            Self::RoutePosture => Err("must be diagonal or orthogonal"),
            Self::RouteBudget => Err("must be a probe budget from 1 to 65536"),
            Self::GlossScope => Err("must be selected"),
            Self::GlossStrength => Err("must be off, weak, or strong"),
            Self::RetraceIds => Err("must contain 1 to 512 unique non-nil track UUIDs"),
            Self::RetraceTargets => Err("must contain 1 to 512 scoped nets"),
            Self::RetraceReview => Err("must be a map of at most 512 reviewed track changes"),
            Self::RetraceWiden => Err("must contain per-layer lists of unique supported widths"),
            Self::RetraceScope => Err("must be segment or whole_track"),
            Self::HierarchyId
                if value.as_str().is_some_and(|s| {
                    schematic::wiring::parse_id(s, "label-").is_some() || schematic::wiring::parse_id(s, "sheet-symbol-").is_some()
                }) =>
            {
                Ok(())
            }
            Self::SheetExtent if value.as_i64().is_some_and(|n| (1..=2 * MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::Direction if serde_json::from_value::<hierarchy::Direction>(value.clone()).is_ok() => Ok(()),
            Self::LabelOrientation if serde_json::from_value::<schematic::PinOrientation>(value.clone()).is_ok() => Ok(()),
            Self::LabelShape if value.is_null() || value.as_str().and_then(net_labels::parse_shape).is_some() => Ok(()),
            Self::Paper if value.as_str().and_then(sheets::page::Paper::parse).is_some() => Ok(()),
            Self::Orientation if value.as_str().and_then(sheets::page::Orientation::parse).is_some() => Ok(()),
            Self::SheetTemplate if value.is_null() || serde_json::from_value::<sheets::template::TemplateRef>(value.clone()).is_ok() => Ok(()),
            Self::ParameterScope if matches!(value.as_str(), Some("project" | "sheet")) => Ok(()),
            Self::PackageScope if matches!(value.as_str(), Some("none" | "sheet" | "project")) => Ok(()),
            Self::ParameterName if value.as_str().is_some_and(parameters::valid_name) => Ok(()),
            Self::LogicalPartTerminal if no_connect::Target::parse(value).is_some() => Ok(()),
            Self::LogicalPartTerminal => Err("must be a logical {part, terminal} address"),
            Self::PinFunction if value.is_null() || value.as_str().is_some_and(pin_functions::valid_name) => Ok(()),
            Self::DecouplingTies if decoupling::valid_ties(value) => Ok(()),
            Self::DecouplingTies => Err("must be a list of 1 to 4096 decoupling ties"),
            Self::DecouplingLimit if value.is_null() || value.as_i64().is_some_and(|limit| (1..=schematic::MAX_CENTER_NM).contains(&limit)) => Ok(()),
            Self::DecouplingLimit => Err("must be a distance from 1 nm within the coordinate range, or null"),
            Self::ErcFinding if erc::waivers::valid_finding(value) => Ok(()),
            Self::ErcFinding => Err("must be a finding's key, with the sheet of a bus finding"),
            Self::RatingRules if erc::voltage_rating::valid_rules(value) => Ok(()),
            Self::RatingRules => Err("must contain rating rules, each with a category, a field and a percentage from 1 to 100"),
            Self::PinFunction => Err("must be a trimmed pin function name or null"),
            Self::ParameterValue if value.is_null() || value.as_str().is_some_and(|v| v.len() <= parameters::MAX_VALUE_LEN) => Ok(()),
            Self::ParameterText if value.as_str().is_some_and(|v| v.len() <= parameters::MAX_TEXT_LEN) => Ok(()),
            Self::BoardId | Self::SheetId | Self::NetId if value.as_str().is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()) => Ok(()),
            Self::NetTarget
                if WireEndpoint::parse(value).is_some_and(|end| !matches!(end, WireEndpoint::Junction(_)))
                    || serde_json::from_value::<nets::Anchor>(value.clone()).is_ok_and(|anchor| anchor.validate_form().is_ok()) =>
            {
                Ok(())
            }
            Self::BoardSetup | Self::ReferenceIntent | Self::SilkscreenSettings if value.is_object() => Ok(()),
            Self::CopperLayers if value.as_u64().is_some_and(|n| (2..=64).contains(&n) && n.is_multiple_of(2)) => Ok(()),
            Self::AutoHeal | Self::ConnectPins | Self::Disconnect | Self::KeepConnected | Self::KeepWires | Self::StrictErc if value.is_boolean() => {
                Ok(())
            }
            Self::Junctions
                if value.as_array().is_some_and(|ends| {
                    ends.len() <= 2 && ends.iter().all(|end| Self::JunctionId.validate(end).is_ok()) && (ends.len() < 2 || ends[0] != ends[1])
                }) =>
            {
                Ok(())
            }
            Self::Selection if selection::Selection::parse(value).is_some() => Ok(()),
            Self::TransformSelection if selection::Selection::parse_partial(value).is_some() => Ok(()),
            Self::FootprintDefinition
                if value.as_str().is_some_and(|id| id == FOOTPRINT_DEFINITION || board::definition::BASIC_COMPONENT_IDS.contains(&id)) =>
            {
                Ok(())
            }
            Self::FootprintMapping if board::parse_mapping(value).is_some() => Ok(()),
            Self::BoardRotation if value.as_u64().is_some_and(|degrees| degrees < 360) => Ok(()),
            Self::FootprintId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "footprint-")).is_some() => Ok(()),
            Self::FootprintIds
                if value.as_array().is_some_and(|ids| {
                    !ids.is_empty()
                        && ids.len() <= MAX_SYMBOLS
                        && ids.iter().all(|id| Self::FootprintId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                }) =>
            {
                Ok(())
            }
            Self::CircleFootprintIds
                if value
                    .as_array()
                    .is_some_and(|ids| (2..=board::transform::circle::MAX_FOOTPRINTS).contains(&ids.len()) && Self::FootprintIds.validate(value).is_ok()) =>
            {
                Ok(())
            }
            Self::BlockFootprintIds
                if value.as_array().is_some_and(|ids| {
                    !ids.is_empty()
                        && ids.len() <= board::replication::MAX_SOURCE_PARTS
                        && ids.iter().all(|id| Self::FootprintId.validate(id).is_ok())
                        && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
                }) =>
            {
                Ok(())
            }
            Self::PartIds if board::assignment::component_ids(value).is_some() => Ok(()),
            Self::RemovalLimit => board::update::parse_removal_limit(value).map(|_| ()),
            Self::BoardUpdateChangeIds if board::update::parse_exclude_changes(value).is_ok() => Ok(()),
            Self::ResolveExistingFootprints if value.is_boolean() => Ok(()),
            Self::PadNumber if matches!(value.as_u64(), Some(1 | 2)) => Ok(()),
            Self::PadAddress if board::track::pad_address(value).is_some() => Ok(()),
            Self::LandAddress if board::track::land_address(value).is_some() => Ok(()),
            Self::FanoutPads => board::track::fanout::validate_pads(value),
            Self::EscapePads => board::track::fanout::validate_escape_pads(value),
            Self::SidewaysSteps => board::track::validate_sideways_steps(value),
            Self::FanoutDirection => board::track::fanout::validate_direction(value),
            Self::FindText => schematic::replace_text::validate_text(value, false),
            Self::ReplacementText => schematic::replace_text::validate_text(value, true),
            Self::TextKinds => schematic::replace_text::validate_kinds(value),
            Self::TextAddresses => schematic::replace_text::validate_items(value),
            Self::LabelPins => schematic::label_pins::validate_pins(value),
            Self::LabelPinStyle if serde_json::from_value::<schematic::label_pins::Kind>(value.clone()).is_ok() => Ok(()),
            Self::LabelPinStyle => Err("must be local, global or hierarchical"),
            Self::LabelPinLength => schematic::label_pins::validate_length(value),
            Self::FanoutNets => board::track::fanout::validate_nets(value),
            Self::TestPointNets if board::track::fanout::distinct_nets(value, board::test_points::choose::MAX_NETS) => Ok(()),
            Self::TestPointNets => Err("must list 1 to 4096 distinct net names"),
            Self::FanoutReach => board::track::fanout::validate_reach(value),
            Self::NetLabelStyle if serde_json::from_value::<net_labels::Style>(value.clone()).is_ok() => Ok(()),
            Self::PasteLabelStyle if matches!(value.as_str(), Some("local" | "global")) => Ok(()),
            Self::NetLabelId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "net-label-")).is_some() => Ok(()),
            Self::SheetTextId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "text-")).is_some() => Ok(()),
            Self::BusId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "bus-")).is_some() => Ok(()),
            Self::BusEntryId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "bus-entry-")).is_some() => Ok(()),
            Self::BusPoints
                if value.as_array().is_some_and(|points| {
                    (2..=buses::MAX_POINTS).contains(&points.len())
                        && points
                            .iter()
                            .all(|point| serde_json::from_value::<schematic::Point>(point.clone()).is_ok_and(|point| wire::valid_point(&point)))
                }) =>
            {
                Ok(())
            }
            Self::BusEntryDirection if value.as_str().and_then(buses::Direction::parse).is_some() => Ok(()),
            Self::TextHeight if value.as_i64().is_some_and(|n| sheet_text::HEIGHT_RANGE_NM.contains(&n)) => Ok(()),
            Self::TextAlign if serde_json::from_value::<schematic::TextAlign>(value.clone()).is_ok() => Ok(()),
            Self::SheetGraphicId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "graphic-")).is_some() => Ok(()),
            Self::GraphicShape if serde_json::from_value::<sheet_graphics::Shape>(value.clone()).is_ok() => Ok(()),
            Self::GraphicStroke if value.as_i64().is_some_and(|n| sheet_graphics::STROKE_RANGE_NM.contains(&n)) => Ok(()),
            Self::LineStyle if serde_json::from_value::<sheet_graphics::LineStyle>(value.clone()).is_ok() => Ok(()),
            Self::Name | Self::Text if value.is_string() => Ok(()),
            Self::GlobPattern if value.as_str().is_some_and(|s| glob::validate_pattern(s).is_ok()) => Ok(()),
            Self::PartFieldName if value.as_str().is_some_and(|s| part_groups::validate_field(s).is_ok()) => Ok(()),
            Self::SymbolId if value.as_str().and_then(schematic::parse_symbol_id).is_some() => Ok(()),
            Self::SymbolDefinition if value.as_str().is_some_and(board::definition::valid_id) => Ok(()),
            Self::Coordinate if value.as_i64().is_some_and(|n| (-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::Displacement if value.as_i64().is_some_and(|n| (-2 * MAX_CENTER_NM..=2 * MAX_CENTER_NM).contains(&n)) => Ok(()),
            Self::Revision if value.as_u64().is_some() => Ok(()),
            Self::JunctionRevision => junction_revision(value).map(|_| ()).ok_or("must be an unsigned integer revision or its decimal string"),
            Self::WireId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "wire-")).is_some() => Ok(()),
            Self::JunctionId if value.as_str().and_then(|id| schematic::wiring::parse_id(id, "junction-")).is_some() => Ok(()),
            Self::WireAnchor if wire::Anchor::parse(value).is_some() => Ok(()),
            Self::WireEndpoint if matches!(wire::Anchor::parse(value), Some(wire::Anchor::Existing(_) | wire::Anchor::Split { .. })) => Ok(()),
            Self::WireBends if wire::parse_bends(value).is_some() => Ok(()),
            Self::Point if serde_json::from_value::<schematic::Point>(value.clone()).ok().is_some_and(|point| wire::valid_point(&point)) => Ok(()),
            Self::DisplacementPoint
                if value.as_object().is_some_and(|v| v.len() == 2)
                    && value.get("x_nm").is_some_and(|x| Self::Displacement.validate(x).is_ok())
                    && value.get("y_nm").is_some_and(|y| Self::Displacement.validate(y).is_ok()) =>
            {
                Ok(())
            }
            Self::Rotation if matches!(value.as_u64(), Some(0 | 90 | 180 | 270)) => Ok(()),
            Self::MirrorAxis if value.as_str().and_then(schematic::MirrorAxis::parse).is_some() => Ok(()),
            Self::Terminal if Terminal::parse(value).is_some() => Ok(()),
            Self::Selection => Err("must contain bounded unique symbol and wire ID lists"),
            Self::TransformSelection => Err(
                "must contain bounded unique symbol, wire, net label, text, drawing, bus, bus entry, sheet symbol, hierarchical label, sheet pin and no-connect ID lists",
            ),
            Self::HierarchyId => Err("must identify a sheet symbol or hierarchical label"),
            Self::SheetPinId if value.as_str().and_then(|s| schematic::wiring::parse_id(s, "label-")).is_some() => Ok(()),
            Self::SheetPinId => Err("must identify a sheet pin by its label ID"),
            Self::SheetExtent => Err("must be a positive extent within schematic bounds"),
            Self::Direction => Err("must be input, output, bidirectional, tri_state or passive"),
            Self::LabelOrientation => Err("must be right, down, left or up"),
            Self::LabelShape => Err("must be input, output, bidirectional, tri_state, passive or null"),
            Self::Paper => Err("must be a4, a3, a2, a1 or a0"),
            Self::SheetTemplate => Err("must be {library, name, revision} or null"),
            Self::Orientation => Err("must be landscape or portrait"),
            Self::ParameterScope => Err("must be project or sheet"),
            Self::PackageScope => Err("must be none, sheet or project"),
            Self::ParameterName => Err("must be 1 to 64 ASCII letters, digits and _, starting with a letter"),
            Self::ParameterValue => Err("must be a string of at most 1000 bytes, or null"),
            Self::ParameterText => Err("must be a string of at most 4096 bytes"),
            Self::SheetId => Err("must identify a sheet by UUID"),
            Self::BoardId => Err("must identify a board by UUID"),
            Self::NetId => Err("must identify a persistent net by UUID"),
            Self::NetTarget => Err("must identify a terminal, net label or hierarchical port"),
            Self::BoardSetup | Self::ReferenceIntent | Self::SilkscreenSettings => Err("must contain a settings object"),
            Self::CopperLayers => Err("must select an even copper-layer count from 2 through 64"),
            Self::AutoHeal | Self::ConnectPins | Self::Disconnect | Self::KeepConnected | Self::KeepWires | Self::StrictErc => {
                Err("must be a boolean")
            }
            Self::Junctions => Err("must contain at most two distinct junction IDs"),
            Self::FootprintDefinition => Err("must identify an available built-in footprint"),
            Self::FootprintMapping => Err("must map terminal IDs to pad IDs of 1 to 8 letters, digits, +, - or _"),
            Self::BoardRotation => Err("must be a whole-degree orientation from 0 through 359"),
            Self::FootprintId => Err("must identify a placed footprint"),
            Self::PartIds => Err("must contain unique component IDs within the symbol limit"),
            Self::BoardUpdateChangeIds => Err("must be an array of unique positive board update change IDs"),
            Self::FootprintIds => Err("must contain unique placed footprint IDs within the symbol limit"),
            Self::CircleFootprintIds => Err("must contain 2 to 512 unique placed footprint IDs"),
            Self::BlockFootprintIds => Err("must contain 1 to 256 unique placed footprint IDs"),
            Self::ResolveExistingFootprints => Err("must be a boolean"),
            Self::PadNumber => Err("must be physical pad 1 or 2"),
            Self::PadAddress => Err("must give a footprint ID and a pad number on the addressed board"),
            Self::LandAddress => Err("must give a footprint ID and a pad number on the addressed board, and at most a point at on its copper"),
            Self::NetLabelStyle => Err("must be local, global or bus"),
            Self::PasteLabelStyle => Err("must be local or global"),
            Self::NetLabelId => Err("must identify a named net label"),
            Self::SheetTextId => Err("must identify a text note"),
            Self::BusId => Err("must identify a bus"),
            Self::BusEntryId => Err("must identify a bus entry"),
            Self::BusPoints => Err("must contain 2 to 66 points with whole-nanometer x_nm and y_nm within the schematic bounds"),
            Self::BusEntryDirection => Err("must be up_right, down_right, down_left or up_left"),
            Self::TextHeight => Err("must be a letter height from 100000 to 10000000 nanometers"),
            Self::TextAlign => Err("must be start, middle or end"),
            Self::SheetGraphicId => Err("must identify a drawing"),
            Self::GraphicShape => Err("must be a line with 2 to 64 points or a rectangle with start and end corners"),
            Self::GraphicStroke => Err("must be a line width from 10000 to 2000000 nanometers"),
            Self::LineStyle => Err("must be solid, dashed or dotted"),
            Self::Name | Self::Text => Err("must be a string"),
            Self::GlobPattern => Err("must contain 1–200 characters without control characters"),
            Self::PartFieldName => Err("must contain 1–64 trimmed characters without control characters"),
            Self::SymbolId => Err("must identify a placed symbol"),
            Self::SymbolDefinition => Err("must identify a native symbol"),
            Self::Coordinate => Err("must be a whole number of nanometers within the schematic bounds"),
            Self::Displacement => Err("must be a whole displacement within twice the schematic coordinate bounds"),
            Self::Revision => Err("must be a nonnegative integer revision"),
            Self::WireId => Err("must identify a wire"),
            Self::JunctionId => Err("must identify a junction or free endpoint"),
            Self::WireAnchor => Err("must identify a terminal, junction or bounded free point"),
            Self::WireEndpoint => Err("must identify an existing terminal, junction or point on a wire"),
            Self::WireBends => Err("must contain at most 64 bounded points"),
            Self::Point => Err("must be a point with whole-nanometer x_nm and y_nm within the schematic bounds"),
            Self::DisplacementPoint => Err("must have whole-nanometer x_nm and y_nm within twice the coordinate bounds"),
            Self::Rotation => Err("must be 0, 90, 180 or 270 degrees"),
            Self::MirrorAxis => Err("must be horizontal or vertical"),
            Self::Terminal => Err("must identify a symbol and one of its terminal numbers"),
        }
    }
}

/// Canonical RFC 4122 UUID schema that rejects the all-zero nil UUID.
pub(crate) fn non_nil_uuid_schema() -> Value {
    json!({"type":"string","format":"uuid","not":{"const":uuid::Uuid::nil()}})
}

/// Lowercase hyphenated non-nil UUID schema; one spelling per identity aligns `uniqueItems`
/// with decoded runtime checks across both ECMA-262 and Python JSON Schema validators.
fn canonical_non_nil_uuid_schema() -> Value {
    let mut item = non_nil_uuid_schema();
    item["pattern"] = json!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\\s\\S])");
    item
}

/// Publish the strict bounded point representation used by free wire endpoints and bends.
fn point_schema() -> Value {
    xy_schema(ParamKind::Coordinate)
}

/// Give both nanometer axes the same scalar bounds and disallow extra keys.
fn xy_schema(axis: ParamKind) -> Value {
    json!({"type": "object", "properties": {"x_nm": axis.schema(), "y_nm": axis.schema()}, "required": ["x_nm", "y_nm"], "additionalProperties": false})
}

/// Publish a strict fixed interface endpoint alongside ordinary terminals and junctions.
fn hierarchy_endpoint_schema(kind: &str) -> Value {
    let mut properties = Map::new();
    properties
        .insert(kind.into(), json!({"type":"string", "pattern":if kind == "net_label" { "^net-label-[1-9][0-9]*$" } else { "^label-[1-9][0-9]*$" }}));
    json!({"type":"object", "properties":properties, "required":[kind], "additionalProperties":false})
}

/// A parameter of a command.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    /// Whether omission is rejected before the command executes.
    pub required: bool,
    pub name: &'static str,
    pub summary: &'static str,
    kind: ParamKind,
}

/// A command as people and agents see it.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub id: &'static str,
    /// What a menu calls it.
    pub title: &'static str,
    pub summary: &'static str,
    /// Required and optional inputs published by command discovery.
    pub params: &'static [Param],
}

impl Command {
    /// Describe the command and its required inputs for discovery by MCP clients. Sheet-scoped
    /// commands gain an optional `sheet`. Connected reshape flags describe which drag mode accepts them.
    /// `schematic.set_no_connect` and `pcb.check_reference_copper` publish a top-level `oneOf`
    /// describing their mutually exclusive input forms.
    /// `library.review_package_map` publishes a top-level `oneOf` of its two input forms: `record`
    /// alone, or the full catalog reference alone.
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "title": self.title, "summary": self.summary, "params": self.parameter_schema(None)})
    }

    /// Build a closed parameter schema directly from typed entries. Nested review
    /// intents omit the outer revision, but use the same native parameter declarations.
    /// Cross-parameter rules that a `Param` list cannot express (`dependentRequired`, `allOf`,
    /// `if`/`then`, a top-level `oneOf` of exclusive forms) are added here by command ID.
    /// Zone commands add their whole-object layer selector: exactly one of `layer` or `layers`
    /// when adding, at most one when editing.
    /// `pcb.tune_track_length` takes `add_length_nm` alone, `target_length_nm` with `target`
    /// (and optional `from`/`to`), or `group` with `member`. `pcb.tune_pair_length` takes
    /// `add_length_nm` alone, `target_length_nm` alone, or `group` with `member`.
    /// `pcb.route_pair` takes both end pads or neither.
    /// `pcb.export_assembly` uses the single-board subset of the fabrication configuration.
    /// `pcb.estimate_impedance` takes either `track` alone or `side` with `width_nm`.
    /// `comment.add` takes `sheet` or `board` but not both, and needs `at` without an object or
    /// for a net.
    /// `pcb.calculate_impedance` takes either a `cross_section` without the stackup inputs, or
    /// `signal_layer`, `reference_layers` and `topology` without a `cross_section`.
    fn parameter_schema(&self, omit: Option<&str>) -> Value {
        let included = || self.params.iter().filter(|p| Some(p.name) != omit);
        let mut params: Map<String, Value> = included()
            .map(|p| {
                let mut schema = p.kind.schema();
                if self.id == EXPORT_ASSEMBLY && p.name == "configuration" {
                    // The object arm is closed, so omitting panel also forbids it in JSON Schema.
                    if let Some(properties) = schema["oneOf"][1]["properties"].as_object_mut() {
                        properties.remove("panel");
                    }
                }
                schema["description"] = json!(p.summary);
                (p.name.to_owned(), schema)
            })
            .collect();
        if sheets::scoped_command(self.id) {
            let description = if matches!(self.id, CONNECT_PINS | wire::route::ROUTE_WIRE) {
                "Sheet UUID from inspection. When omitted, the sheet holding both symbols is used; terminals on different sheets are refused."
            } else {
                "Sheet UUID from inspection. Required when the project has multiple sheets; omission is compatible with one-sheet projects."
            };
            params.insert("sheet".to_owned(), json!({"type":"string", "format":"uuid", "description":description}));
        }
        let required: Vec<&str> = included().filter(|p| p.required).map(|p| p.name).collect();
        let mut schema = json!({"type": "object", "properties": params, "required": required, "additionalProperties": false});
        if self.id == library::sources::CHECK_LAND_PATTERN_DEVIATION {
            schema["oneOf"] = json!([
                {"required":["item"],"properties":{"library":false,"definition":false,"definition_revision":false}},
                {"required":["library","definition","definition_revision"],"properties":{"item":false}}
            ]);
        }
        if self.id == library::sources::GENERATE_LAND_PATTERN_FOOTPRINT {
            schema["oneOf"] = json!([{"required":["input"]}, {"required":["preset"]}]);
        }
        if self.id == sheet_split::SPLIT {
            schema["dependentRequired"] = json!({"x_nm":["y_nm"], "y_nm":["x_nm"]});
        }
        if self.id == nets::PROPOSE_PAIRS {
            schema["dependentRequired"] = json!({"positive_suffix":["negative_suffix"], "negative_suffix":["positive_suffix"]});
        }
        if self.id == EXPORT_FABRICATION {
            schema["allOf"] = json!([{
                "if": {"properties": {"neutral_net_names": {"const": true}}, "required": ["neutral_net_names"]},
                "then": {"properties": {"recipe": false}}
            }]);
            schema["if"] = json!({"required": ["recipe"]});
            schema["then"] = json!({"properties": {"configuration": {"type": "null"}}});
        }
        if self.id == PLACE_FOOTPRINT_ARRAY {
            schema["oneOf"] = json!([
                {
                    "required":["rows","columns"],
                    "properties":{"kind":{"const":"grid"},"count":false,"center":false,"step_mdeg":false,"clockwise":false,"rotate_copies":false},
                    "not":{"properties":{"rows":{"const":1},"columns":{"const":1}}},
                    "allOf":[
                        {"if":{"properties":{"rows":{"minimum":2}}},
                         "then":{"required":["row_pitch_nm"],"properties":{"row_pitch_nm":{"not":{"const":0}}}}},
                        {"if":{"properties":{"columns":{"minimum":2}}},
                         "then":{"required":["column_pitch_nm"],"properties":{"column_pitch_nm":{"not":{"const":0}}}}}
                    ]
                },
                {
                    "required":["count","center"],
                    "properties":{"kind":{"const":"circular"},"rows":false,"columns":false,"row_pitch_nm":false,"column_pitch_nm":false,"anchor":false}
                }
            ]);
        }
        if self.id == board::impedance::ESTIMATE_IMPEDANCE {
            // A track alone, or a side with its width; the handler refuses any mix of the two.
            schema["oneOf"] = json!([
                {"required":["track"],"properties":{"side":false,"width_nm":false}},
                {"required":["side","width_nm"],"properties":{"track":false}}
            ]);
        }
        if self.id == board::impedance::CALCULATE_IMPEDANCE {
            // A confirmed cross-section alone, or the stack inputs to resolve one; the handler refuses
            // a mix, naming the stack input given with the cross-section.
            schema["oneOf"] = board::impedance::request_forms();
            schema["allOf"] = json!([board::impedance::trial_schema()]);
        }
        if self.id == board::zones::ADD_ZONE {
            schema["oneOf"] = board::zones::add_layer_selector();
        }
        if self.id == board::zones::reshape::SPLIT_ZONE {
            schema["oneOf"] = board::zones::reshape::split_selector();
        }
        if self.id == board::zones::SET_ZONE {
            schema["not"] = board::zones::set_layer_selector();
        }
        if self.id == SET_FOOTPRINT_REFERENCE_SETTINGS {
            // At least one of set and reset, and no setting in both; the handler refuses the same requests.
            (schema["anyOf"], schema["not"]) = board::reference::bulk::Settings::request_rules();
        }
        if self.id == no_connect::SET {
            schema["oneOf"] = json!([{"required":["target"]}, {"required":["targets"]}]);
        }
        if self.id == easyeda_import::IMPORT {
            // Exactly one input form; the handler refuses both or neither.
            schema["oneOf"] = json!([
                {"required":["text"], "not":{"required":["archive"]}},
                {"required":["archive"], "not":{"required":["text"]}}
            ]);
        }
        if self.id == library::sources::REVIEW_PACKAGE_MAP {
            // A draft `record` alone, or the full catalog reference alone; `package` is optional in both.
            schema["oneOf"] = json!([
                {"required":["record"], "not":{"anyOf":[{"required":["library"]}, {"required":["definition"]}, {"required":["definition_revision"]}]}},
                {"required":["library", "definition", "definition_revision"], "not":{"required":["record"]}}
            ]);
        }
        if self.id == board::round_corners::ROUND_CORNERS {
            schema["oneOf"] = json!([{"required":["radius_nm"]}, {"required":["radius_widths"]}]);
        }
        if self.id == board::reference_check::CHECK {
            // Only the handler can check that the board has no saved profiles for the third form.
            schema["oneOf"] = json!([
                {"required":["profile"]},
                {"required":["references"]},
                {
                    "required":["maximum_return_via_distance_nm"],
                    "not":{"anyOf":[{"required":["profile"]}, {"required":["references"]}]}
                }
            ]);
        }
        if self.id == board::fabrication::review::connectivity::CHECK_CONNECTIVITY {
            schema["oneOf"] = json!([{"required":["package"]}, {"required":["files"]}]);
        }
        if self.id == CHECK_OUTPUT_ORIGINS {
            schema["anyOf"] = json!([{"required":["package"]}, {"required":["recipe"]}, {"required":["outputs"]}]);
            schema["dependentRequired"] = json!({"package_name":["package"]});
        }
        if self.id == RESHAPE_TRACKS {
            schema["allOf"] = json!(["allow_copper_collisions", "allow_clearance_violations"].map(|flag| json!({
                "if": {"required": [flag], "properties": {(flag): {"const": true}}},
                "then": {"required": ["mode"], "properties": {"mode": {"const": "highlight"}}}
            })));
            schema["if"] = json!({"required":["mode"]});
            schema["then"] = json!({"properties":{"tracks":{"maxItems":board::track::MAX_PATH_POINTS}}});
        }
        if self.id == FENCE_ROUTE {
            schema["oneOf"] = json!([
                {"required": ["tracks"], "not": {"anyOf": [{"required": ["pair"]}, {"required": ["positive_tracks"]}, {"required": ["negative_tracks"]}]}},
                {"required": ["pair", "positive_tracks", "negative_tracks"], "not": {"required": ["tracks"]}},
            ]);
        }
        if self.id == netlist::COMPARE_NETLIST {
            schema["oneOf"] = json!([{"required":["netlist"]}, {"required":["inputs"]}]);
            // A pin map compares exactly one pair and has no full report.
            schema["if"] = json!({"required":["pin_map"]});
            schema["then"] = json!({"properties":{"inputs":{"maxItems":2},"report":{"const":"summary"}}});
        }
        if self.id == SET_VIA_STITCH_GROUP {
            schema["oneOf"] = json!([
                {"required": ["group"], "not": {"required": ["clear"]}},
                {"required": ["clear"], "properties": {"clear": {"const": true}}, "not": {"required": ["group"]}},
            ]);
        }
        if self.id == ADD_TRACKS {
            schema["if"] = json!({"required":["segment_widths_nm"]});
            schema["then"] = board::track::segment_width_arity_schema();
            // Preparation enforces the documented loop-removal exclusion. Adding a top-level
            // negation here would break the published contract and leak into circular prefixes.
        }
        if self.id == ROUTE_PAIR {
            // End pads fan out both tracks or neither.
            schema["dependentRequired"] = json!({"end_positive": ["end_negative"], "end_negative": ["end_positive"]});
        }
        if self.id == library::sources::PREVIEW_ADOPTION {
            // Continuing a publisher-note review supplies both the review token and page offset, or neither.
            schema["dependentRequired"] = json!({"note_offset": ["preview"], "preview": ["note_offset"]});
        }
        if self.id == review_comments::ADD {
            schema["not"] = review_comments::add_place_exclusion();
            schema["if"] = review_comments::add_needs_at();
            schema["then"] = json!({"required": ["at"]});
        }
        if self.id == RETRACE_TRACKS {
            schema["oneOf"] = json!([{"required":["tracks"]},{"required":["target"]},{"required":["targets"]},{"required":["all_routes"]}]);
            // The selector is a flag that can only be set, never turned off.
            schema["properties"]["all_routes"]["const"] = json!(true);
            // A preview takes no reviewed changes; an apply needs them.
            schema["anyOf"] = json!([
                {"required":["dry_run"],"properties":{"dry_run":{"const":true}},"not":{"required":["reviewed"]}},
                {"required":["reviewed"],"properties":{"dry_run":{"const":false}}}
            ]);
        }
        if self.id == STRAIGHTEN_TRACKS {
            schema["oneOf"] = json!([{"required": ["tracks"]}, {"required": ["target"]}]);
        }
        if self.id == TUNE_TRACK_LENGTH {
            // An added length alone, a target length with the net (and optional pads) it measures,
            // or a matching group with the member tuned to its target.
            let measurement = ["target_length_nm", "target", "from", "to"].map(|key| json!({"required": [key]}));
            let group = ["group", "member"].map(|key| json!({"required": [key]}));
            let add = json!({"required": ["add_length_nm"]});
            schema["oneOf"] = json!([
                {"required": ["add_length_nm"], "not": {"anyOf": measurement.iter().chain(&group).collect::<Vec<_>>()}},
                {"required": ["target_length_nm", "target"], "not": {"anyOf": group.iter().chain([&add]).collect::<Vec<_>>()}},
                {"required": ["group", "member"], "not": {"anyOf": measurement.iter().chain([&add]).collect::<Vec<_>>()}}
            ]);
            // A measured span names both pads or neither.
            schema["dependentRequired"] = json!({"from": ["to"], "to": ["from"]});
            schema["if"] = at_most_guard();
            schema["then"] = json!({"required": ["add_length_nm"]});
        }
        if self.id == TUNE_PAIR_LENGTH {
            // An added length, a target for the pair's mean length, or a matching group with the
            // pair's member tuned to its target.
            let (add, target) = (json!({"required": ["add_length_nm"]}), json!({"required": ["target_length_nm"]}));
            let group = ["group", "member"].map(|key| json!({"required": [key]}));
            schema["oneOf"] = json!([
                {"required": ["add_length_nm"], "not": {"anyOf": [&target, &group[0], &group[1]]}},
                {"required": ["target_length_nm"], "not": {"anyOf": [&group[0], &group[1], &add]}},
                {"required": ["group", "member"], "not": {"anyOf": [&target, &add]}}
            ]);
            schema["if"] = at_most_guard();
            schema["then"] = json!({"required": ["add_length_nm"]});
        }
        if self.id == PROPOSE_PARALLEL_RUN_FIX {
            schema["oneOf"] = json!([
                {"required": ["nets"], "not": {"required": ["tracks"]}},
                {"required": ["tracks"], "not": {"required": ["nets"]}}
            ]);
            schema["properties"]["tracks"]["minItems"] = json!(2);
        }
        schema
    }
}

/// The guard of the tune commands' `if`/`then`: `at_most: true` caps an added length, so with it
/// the `then` requires `add_length_nm`, which the `oneOf` keeps apart from a target or a group,
/// as the handlers refuse it. `at_most: false` (or absent) stays valid with every form.
fn at_most_guard() -> Value {
    json!({"required": ["at_most"], "properties": {"at_most": {"const": true}}})
}

const INTENT_VERSION: Param =
    Param { required: true, name: "version", summary: "Authored electrical intent contract version", kind: ParamKind::IntentVersion };
const INTENT_TARGET: Param =
    Param { required: true, name: "target", summary: "An existing scoped net or project-owned net class", kind: ParamKind::IntentTarget };
const NAME: Param = Param { required: true, name: "name", summary: "The project's name", kind: ParamKind::Name };
const NEW_NAME: Param = Param { required: false, name: "name", summary: "The project's name (default Untitled)", kind: ParamKind::Name };
const NEW_BOARD_NAME: Param = Param { required: false, name: "name", summary: "The board's name (default Board)", kind: ParamKind::Name };
/// Compatibility command for callers that placed resistors before the symbol picker.
pub const PLACE_RESISTOR: &str = "schematic.place_resistor";
/// Place an unplaced unit of an existing part using its pinned definition.
pub const PLACE_UNIT: &str = "schematic.place_unit";
/// Complete equivalent loose units into packages only with an explicit sheet or project scope.
pub const COMPLETE_PACKAGES: &str = "schematic.complete_packages";

/// The assembly variant an export draws or lists.
const VARIANT: Param = Param {
    name: "variant",
    required: false,
    summary: "Assembly variant UUID from project.inspect_variants; absent or null exports Base",
    kind: ParamKind::VariantSelection,
};

/// Place a new part from a native symbol and select its initial schematic unit.
pub const PLACE_SYMBOL: &str = "schematic.place_symbol";
/// The command that joins two inspected symbol terminals with an undoable wire.
pub const CONNECT_PINS: &str = "schematic.connect_pins";
/// Draw a complete orthogonal wire between terminals, junctions or new free endpoints.
pub const DRAW_WIRE: &str = "schematic.draw_wire";
/// Remove one wire while preserving all other edges in its net.
pub const DELETE_WIRE: &str = "schematic.delete_wire";
/// Split a wire into two at a point on it, still connected through a new junction.
pub const SLICE_WIRE: &str = "schematic.slice_wire";
/// Connect two wires at one ordinary crossing through a new shared junction, keeping their routes.
pub const JOIN_WIRES: &str = "schematic.join_wires";
pub const MOVE_WIRE_SEGMENT: &str = "schematic.move_wire_segment";
pub const MOVE_WIRE_CORNER: &str = "schematic.move_wire_corner";
pub const MOVE_JUNCTION: &str = "schematic.move_junction";
/// Attach a free endpoint or junction and all its routes to an existing terminal or junction.
pub const ATTACH_JUNCTION: &str = "schematic.attach_junction";
/// Normalize selected wires and connect exact pin contacts as one undoable edit.
pub const HEAL_WIRES: &str = "schematic.heal_wires";
/// Detach one straight leg from its neighboring legs, pins and shared junctions.
pub const BREAK_WIRE: &str = "schematic.break_wire";
/// Remove one straight leg of a wire, leaving the rest of its route with free ends.
pub const DELETE_WIRE_SEGMENT: &str = "schematic.delete_wire_segment";
/// List the wire branches at a junction and preview detaching one. Read-only.
pub const INSPECT_JUNCTION: &str = "schematic.inspect_junction";
/// Detach one wire branch from a junction, keeping its far end and the other branches.
pub const DETACH_JUNCTION_BRANCH: &str = "schematic.detach_junction_branch";
/// Move and optionally orient a symbol, retaining connections or preserving its old wire paths.
pub const MOVE_SYMBOL: &str = "schematic.move_symbol";
/// Turn a symbol a quarter turn counterclockwise.
pub const ROTATE_SYMBOL: &str = "schematic.rotate_symbol";
/// Reflect a symbol horizontally or vertically about its center, retaining attached wires.
pub const MIRROR_SYMBOL: &str = "schematic.mirror_symbol";
/// Remove a symbol and, unless `keep_wires` is set, the wires attached to it.
pub const DELETE_SYMBOL: &str = "schematic.delete_symbol";
/// Set component fields and optional placed-symbol coordinates/orientation in one undo step.
pub const SET_SYMBOL_FIELDS: &str = "schematic.set_symbol_fields";
/// `schematic.set_symbol_fields` parameters that edit the symbol; a request must name at least
/// one of them, and each omitted one keeps its current state.
const SYMBOL_FIELD_EDITS: [&str; 9] =
    ["reference", "value", "designator_locked", "metadata", "field_layout", "rotation", "x_nm", "y_nm", "simulation_source"];
/// Assign a pinned generic footprint and record its physical pad mapping.
pub const PLACE_FOOTPRINT: &str = "pcb.place_footprint";
pub use board::assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINTS};
pub use board::back_annotation::{APPLY_REFERENCE_RENAME, PREVIEW_REFERENCE_RENAME, PREVIEW_REFERENCE_RENUMBER};
pub use board::near::PLACE_NEAR_PAD;
pub use board::replication::layout::COPY_BLOCK_LAYOUT;
pub use board::transform::array::{self as footprint_array, PLACE_FOOTPRINT_ARRAY};
pub use board::transform::circle::{self as footprint_circle, ARRANGE_ON_CIRCLE};
pub use board::transform::{ALIGN_FOOTPRINTS, ALIGN_MODES, AlignMode, SWAP_FOOTPRINTS};
pub use board::update::INITIALIZE_BASELINE as INITIALIZE_UPDATE_BASELINE;
pub use board::update::{APPLY_UPDATE, CANCEL_UPDATE, PREVIEW_UPDATE, SET_REMOVAL_LIMIT};
pub use library::sources::{APPLY_FOOTPRINT_REVISION, APPLY_FOOTPRINT_REVISIONS, is_footprint_revision};
/// Set a footprint's board-local position and counterclockwise whole-degree orientation atomically.
pub const SET_FOOTPRINT_TRANSFORM: &str = "pcb.set_footprint_transform";
/// Move a placed footprint's reference without moving its physical package.
pub const SET_FOOTPRINT_REFERENCE_OFFSET: &str = "pcb.set_footprint_reference_offset";
/// Edit a placement's printed text and appearance independently of its component reference.
pub const SET_FOOTPRINT_REFERENCE_TEXT: &str = board::reference::SET_REFERENCE_TEXT;
/// Change or reset shared reference text settings of several footprints in one undo step.
pub const SET_FOOTPRINT_REFERENCE_SETTINGS: &str = board::reference::bulk::SET_REFERENCE_SETTINGS;
/// Move default references of the addressed footprints clear of pads, other references and the board edge.
pub const TIDY_FOOTPRINT_REFERENCES: &str = board::reference::placement::TIDY_REFERENCES;
/// Remove board placements while retaining components and physical package assignments.
pub const DELETE_FOOTPRINTS: &str = "pcb.delete_footprints";
/// Initialize stable layers and a rigid stackup, explicitly opting in to existing pad resolution.
pub const INITIALIZE_BOARD_SETUP: &str = "pcb.initialize_board_setup";
/// Atomically replace a validated board setup while retaining its profile identity.
pub const SET_BOARD_SETUP: &str = "pcb.set_board_setup";
pub use board::setup::groups::INSPECT_LAYER_GROUPS;
pub use board::setup::preview::{CANCEL_BOARD_SETUP_PREVIEW, PREVIEW_BOARD_SETUP};
pub use board::stack_exchange::{EXPORT_STACKUP_IPC2581, PREVIEW_STACKUP_IPC2581};
/// Set board-local physical silkscreen text height, stroke width and pad clearance.
pub const SET_SILKSCREEN: &str = "pcb.set_silkscreen";
const BOARD: Param = Param {
    required: false,
    name: "board",
    summary: "Board UUID from inspection; omission uses the single-board compatibility default",
    kind: ParamKind::BoardId,
};
const MATCHING_GROUP_ID: Param = Param { required: true, name: "group", summary: "Matching group UUID from inspection", kind: ParamKind::ClassId };
const MATCHING_GROUP_NAME: Param =
    Param { required: true, name: "name", summary: "Display name, trimmed, at most 200 characters; not an identity", kind: ParamKind::Text };
const MATCHING_GROUP_MEMBERS: Param = Param {
    required: true,
    name: "members",
    summary: "Two to 128 distinct members, each {\"kind\":\"net\",\"net\":<persistent net UUID>}, {\"kind\":\"path\",\"from\":<pad>,\"to\":<pad>} or {\"kind\":\"pair\",\"pair\":<differential pair UUID>}",
    kind: ParamKind::MatchingMembers,
};
const MATCHING_GROUP_REFERENCE: Param = Param {
    required: false,
    name: "reference",
    summary: "Optional member the others are compared against; omit or null for none",
    kind: ParamKind::MatchingReference,
};
const MATCHING_GROUP_TOLERANCE: Param = Param {
    required: true,
    name: "tolerance",
    summary: "absolute: longest minus shortest member; relative_to_reference: each member against the reference; length_nm from 1 nm to 1 m",
    kind: ParamKind::MatchingTolerance,
};
const MATCHING_GROUP_PAIR_SKEW: Param = Param {
    required: false,
    name: "max_pair_skew_nm",
    summary: "Optional largest |positive minus negative| skew each pair member may have, 1 nm to 1 m; omit or null for none",
    kind: ParamKind::MatchingPairSkew,
};
const MATCHING_GROUP_DRY_RUN: Param =
    Param { required: false, name: "dry_run", summary: "Validate the same edit and report it without publishing", kind: ParamKind::Flag };
const JUNCTION_REVISION: Param = Param {
    required: true,
    name: "expected_revision",
    summary: "Revision from inspect_junction as revision_exact (decimal string) or revision (integer)",
    kind: ParamKind::JunctionRevision,
};

/// Parse a junction command's `expected_revision` from either an unsigned JSON integer or a
/// canonical base-10 decimal string within `u64` (no sign, redundant leading zeros, whitespace,
/// or exponent). Returns `None` for any other JSON type, non-canonical spelling, or out-of-range
/// value.
fn junction_revision(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let text = value.as_str()?;
        let revision = text.parse::<u64>().ok()?;
        (revision.to_string() == text).then_some(revision)
    })
}

const EXPECTED_REVISION: Param =
    Param { required: true, name: "expected_revision", summary: "Revision returned by inspect_project", kind: ParamKind::Revision };
const PREVIEW_CLASS_ASSIGNMENT: Param =
    Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Preview before/after bindings for registered nets without editing" };
const PREVIEW_GROUP_ASSIGNMENT: Param =
    Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Preview before/after memberships without editing" };
const RULE_SET: Param = Param {
    required: true,
    name: "document",
    summary: "A complete pcbcraft-rule-set/1 document, /2 with drill or slot limits, or /3 with net scopes",
    kind: ParamKind::RuleSet,
};
const RULE_CSV: Param =
    Param { required: true, name: "csv", summary: "A versioned pcbcraft-rules-csv/1 UTF-8 CSV document of at most 1 MiB", kind: ParamKind::RuleCsv };
const RULE_SET_REMOVE_MISSING: Param = Param {
    required: false,
    name: "remove_missing",
    summary: "Also remove net classes and scoped rules the document's sections do not have; off when omitted. A class still in use is never removed, and a scoped rule that limits something is removed only with apply_looser_limits",
    kind: ParamKind::Flag,
};
const RULE_SET_APPLY_LOOSER: Param = Param {
    required: false,
    name: "apply_looser_limits",
    summary: "Apply limits looser than the project's own, on the board, its classes and its scoped rules, instead of keeping them; off when omitted",
    kind: ParamKind::Flag,
};
const PAIR_REVISION: Param = Param {
    name: "expected_revision",
    kind: ParamKind::PairRevision,
    required: true,
    summary: "Revision from inspect_project; encode as an unsigned 64-bit JSON integer token without a fraction or exponent",
};
const PAIR_ID: Param = Param { name: "pair", kind: ParamKind::PairId, required: true, summary: "Pair UUID; use a fresh UUID for creation" };
const PAIR_NAME: Param =
    Param { name: "name", kind: ParamKind::PairName, required: true, summary: "Trimmed nonempty display name, up to 200 characters" };
const PAIR_POSITIVE: Param =
    Param { name: "positive", kind: ParamKind::PairId, required: true, summary: "Persistent positive net UUID in this registry" };
const PAIR_NEGATIVE: Param =
    Param { name: "negative", kind: ParamKind::PairId, required: true, summary: "Persistent negative net UUID in this registry" };
const PAIR_DRY_RUN: Param = Param {
    name: "dry_run",
    kind: ParamKind::Flag,
    required: false,
    summary: "Validate and describe the change without publishing or adding an Undo step",
};
const PAIR_REVIEWED: Param =
    Param { name: "reviewed", kind: ParamKind::Flag, required: false, summary: "Clear NeedsReview when both resulting member nets are active" };
const UPDATE_PLAN_TOKEN: Param = Param {
    required: true,
    name: "plan_token",
    summary: "Opaque token returned by the current session's board-update preview",
    kind: ParamKind::Text,
};
const MOVE_DRY_RUN: Param = Param {
    required: false,
    name: "dry_run",
    summary: "Plan and report the move, its dragged tracks and courtyard overlaps, without changing the project or history",
    kind: ParamKind::Flag,
};
const LABEL_SHAPE: Param = Param {
    name: "shape",
    kind: ParamKind::LabelShape,
    required: false,
    summary: "Global label outline: input, output, bidirectional, tri_state or passive; null for the plain tag. Only global labels take one. When editing, omission keeps the shape while the label stays global.",
};
const LABEL_DRY_RUN: Param = Param {
    required: false,
    name: "dry_run",
    summary: "Validate without editing; return every changed native document before and after, with provisional identities",
    kind: ParamKind::Flag,
};
const AUTO_HEAL: Param = Param {
    required: false,
    name: "auto_heal",
    summary: "Clean up touched wire overlaps, returns and redundant loops; defaults to true. False preserves authored routes; explicit attachments still connect.",
    kind: ParamKind::AutoHeal,
};

const CONNECT_TOUCHING_PINS: Param = Param {
    required: false,
    name: "connect_pins",
    summary: "Connect a pin that lands exactly on another symbol's pin, as drawing a wire between them does; defaults to true. False leaves the two unconnected.",
    kind: ParamKind::ConnectPins,
};
const JOIN_NETS: Param = Param {
    required: false,
    name: "join_nets",
    summary: "Accept that pins landing on wires or other pins join two nets. Defaults to false, which refuses the edit and lists every such pair in the error's merges.",
    kind: ParamKind::Flag,
};

/// Move a group of symbols and wire routes as one revision and undo step.
pub const MOVE_ITEMS: &str = "schematic.move_items";
/// Reflect a group about its grid-snapped center as one revision and undo step.
pub const MIRROR_ITEMS: &str = "schematic.mirror_items";
/// Turn a group a quarter turn counterclockwise about its grid-snapped center as one revision
/// and undo step.
pub const ROTATE_ITEMS: &str = "schematic.rotate_items";
/// Delete a group and its incident connections as one revision and undo step.
pub const DELETE_ITEMS: &str = "schematic.delete_items";
/// Delete-time choice shared by Delete Symbol and Delete Selected Items. The editor passes the
/// schematic preference; other clients pass it explicitly, and omission keeps today's cleanup.
const KEEP_WIRES: Param = Param {
    required: false,
    name: "keep_wires",
    summary: "Keep unselected wires attached to deleted symbols; each ends at the former pin with a free end and stays connected at its other end. Defaults to false, which removes them.",
    kind: ParamKind::KeepWires,
};
const ITEMS: Param = Param {
    required: true,
    name: "items",
    summary: "Symbol and wire IDs from project inspection, with optional named-anchor, no-connect, text, drawing, bus, bus entry, sheet symbol, hierarchical label and sheet pin lists",
    kind: ParamKind::Selection,
};
const TRANSFORMED_ITEMS: Param = Param {
    required: true,
    name: "items",
    summary: "Symbol, wire, net label, text, drawing, bus, bus entry, sheet symbol, hierarchical label, sheet pin and no-connect IDs from project inspection; omitted lists are empty",
    kind: ParamKind::TransformSelection,
};
/// Turns the other way than the default counterclockwise.
const TURN_CLOCKWISE: Param =
    Param { required: false, name: "clockwise", summary: "Turn clockwise instead of counterclockwise", kind: ParamKind::Flag };
/// `dry_run` of the schematic moves and transforms that report `net_changes`.
const SCHEMATIC_MOVE_DRY_RUN: Param = Param {
    required: false,
    name: "dry_run",
    summary: "Plan and report the move and the nets it would split, join or rename, without changing the project or history",
    kind: ParamKind::Flag,
};
const ARRANGED_SYMBOLS: Param =
    Param { required: true, name: "symbols", summary: "Unique symbol IDs on the addressed sheet, in request order", kind: ParamKind::SymbolIds };
const ARRANGE_AXIS: Param = Param {
    required: true,
    name: "axis",
    summary: "The coordinate that changes: x moves symbols horizontally, y vertically. Align on x makes a column; distribute on x makes a row.",
    kind: ParamKind::SymbolAxis,
};
const ARRANGE_GRID: Param = Param {
    required: false,
    name: "grid_nm",
    summary: "Snap spacing for the arrangement, as the editor's active schematic grid; default the 1.27 mm (50 mil) schematic grid",
    kind: ParamKind::SchematicGrid,
};
const ARRANGE_DRY_RUN: Param = Param {
    required: false,
    name: "dry_run",
    summary: "Report the planned positions, following objects, pins landing on another pin, wire or label, and connectivity changes, without changing the project or history",
    kind: ParamKind::Flag,
};
const ALLOW_CONNECTIVITY_CHANGE: Param = Param {
    required: false,
    name: "allow_connectivity_change",
    summary: "Commit even when the move joins, splits or renames a net; default false refuses such a move",
    kind: ParamKind::Flag,
};
const MIRROR_AXIS: Param =
    Param { required: true, name: "axis", summary: "horizontal flips left and right; vertical flips top and bottom", kind: ParamKind::MirrorAxis };

const APPEARANCE: Param = Param {
    required: true,
    name: "appearance",
    summary: "Sparse drawing patch: omit a channel to keep its saved value, set color RGB and/or width_cp in hundredths of a point, or remove one channel with {\"clear\":[\"color\"]} or {\"clear\":[\"width_cp\"]}; null or {} resets to theme defaults",
    kind: ParamKind::NetAppearance,
};
const WIRE: Param = Param { required: true, name: "wire", summary: "Wire ID from inspection", kind: ParamKind::WireId };
const SYMBOL: Param = Param { required: true, name: "symbol", summary: "Placed symbol ID from project inspection", kind: ParamKind::SymbolId };
const SYMBOL_X: Param =
    Param { required: true, name: "x_nm", summary: "Symbol center X in nanometers, increasing right", kind: ParamKind::Coordinate };
const SYMBOL_Y: Param =
    Param { required: true, name: "y_nm", summary: "Symbol center Y in nanometers, increasing down", kind: ParamKind::Coordinate };
/// Placement coordinates for the commands whose reply carries `off_sheet` (see `attach_off_sheet`).
const PLACE_X: Param = Param {
    summary: "Symbol center X in nanometers, increasing right. Absolute: (0, 0) is not the paper corner; see page.at_nm in inspect_project",
    ..SYMBOL_X
};
const PLACE_Y: Param = Param {
    summary: "Symbol center Y in nanometers, increasing down. A placement off the paper succeeds and the reply carries off_sheet",
    ..SYMBOL_Y
};

const HIERARCHY_OBJECT: Param =
    Param { required: true, name: "id", summary: "Sheet-symbol or label ID from inspection", kind: ParamKind::HierarchyId };
const INTERFACE_NAME: Param = Param { required: true, name: "name", summary: "Interface name, unique within the child sheet", kind: ParamKind::Name };
const ANCHOR_X: Param = Param { required: true, name: "x_nm", summary: "Anchor X in nanometers, increasing right", kind: ParamKind::Coordinate };
const ANCHOR_Y: Param = Param { required: true, name: "y_nm", summary: "Anchor Y in nanometers, increasing down", kind: ParamKind::Coordinate };
const BUS_OBJECT: Param = Param { name: "id", kind: ParamKind::BusId, required: true, summary: "Bus ID from inspection." };
const BUS_ENTRY_OBJECT: Param = Param { name: "id", kind: ParamKind::BusEntryId, required: true, summary: "Bus entry ID from inspection." };
const BUS_POINTS: Param =
    Param { name: "points", kind: ParamKind::BusPoints, required: true, summary: "2 to 66 points joined by horizontal or vertical legs." };
const BUS_ENTRY_DIRECTION: Param = Param {
    name: "direction",
    kind: ParamKind::BusEntryDirection,
    required: true,
    summary: "Way from the bus point to the wire end, two grid steps along each axis.",
};
const BUS_ENTRY_NEW_DIRECTION: Param = Param {
    name: "direction",
    kind: ParamKind::BusEntryDirection,
    required: false,
    summary: "Way from the bus point to the wire end; omission keeps the current one.",
};
const DIRECTION: Param = Param { required: true, name: "direction", summary: "Hierarchical interface direction", kind: ParamKind::Direction };
const LABEL_ORIENTATION: Param = Param {
    required: false,
    name: "orientation",
    summary: "Way the label extends from its wire anchor: right, down, left or up. Omitted, add faces output and tri_state labels right and others left; edit keeps an explicitly set orientation, otherwise the facing follows the new direction",
    kind: ParamKind::LabelOrientation,
};
const CLIPBOARD_OBJECTS: Param = Param {
    name: "objects",
    required: false,
    kind: ParamKind::ClipboardHierarchyObjects,
    summary: "Selected root sheet symbols and hierarchical labels; sheet symbols include their complete child subtree",
};
const CATALOG: &[Command] = &[
    Command {
        id: pin_functions::SET,
        title: "Set Pin Function",
        summary: "Select or clear one alternate on a placed part terminal. Reports the before and after name and electrical type. Wiring is unchanged. Undoable.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "target", kind: ParamKind::LogicalPartTerminal, required: true, summary: "Logical {part, terminal} address" },
            Param {
                name: "function",
                kind: ParamKind::PinFunction,
                required: true,
                summary: "Exact alternate name; null restores the primary function",
            },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Report without changing the project or history" },
        ],
    },
    Command {
        id: decoupling::EDIT,
        title: "Edit Decoupling Ties",
        summary: "Add, replace or remove the ties from decoupling capacitors to the supply pins they serve, and set the default longest distance. One tie per capacitor; with several pins the nearest one counts. Reports every tie with its distance on the board. Undoable.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "ties",
                kind: ParamKind::DecouplingTies,
                required: false,
                summary: "Ties to add or replace: the capacitor and the part as component-N, the part's pin numbers, and an optional longest distance; without one the default applies",
            },
            Param { name: "remove", kind: ParamKind::PartIds, required: false, summary: "Capacitors whose ties to remove" },
            Param {
                name: "default_max_distance_nm",
                kind: ParamKind::DecouplingLimit,
                required: false,
                summary: "Longest distance of ties without their own; null for none",
            },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Report without changing the project or history" },
        ],
    },
    Command {
        id: erc::voltage_rating::SET,
        title: "Set Voltage Rating Rules",
        summary: "Choose, per part category, the field that holds the voltage rating and the percentage of it that may be used. The list replaces the project's earlier rules; an empty list removes them. The electrical rules check compares each part of those categories with the declared working voltages of its nets.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "rules",
                kind: ParamKind::RatingRules,
                required: true,
                summary: "One rule per category: its library and id, the voltage field with the rating, and the usable percentage of the rating, such as 50 for 50 % derating",
            },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Report without changing the project or history" },
        ],
    },
    Command {
        id: decoupling::INSPECT,
        title: "Inspect Decoupling Ties",
        summary: "List each decoupling capacitor with the pins it serves, its longest allowed distance and the measured one, pad edge to pad edge between pads on the same net.",
        params: &[BOARD],
    },
    Command {
        id: erc::voltage_rating::INSPECT,
        title: "Inspect Voltage Rating Rules",
        summary: "List the voltage rating rules and every part category used in the project that has a voltage field, with its fields and part count.",
        params: &[],
    },
    Command {
        id: erc::waivers::WAIVE,
        title: "Waive ERC Finding",
        summary: "Accept one finding of the electrical rules check with a reason, in one undo step. It leaves the counts and is listed under waived. It counts again when the circuit behind it changes, and the waiver is then listed under stale_waivers. Waiving a finding again replaces its reason.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "finding",
                kind: ParamKind::ErcFinding,
                required: true,
                summary: "The finding's key from schematic.run_erc. For a bus finding, also the sheet UUID from its sheet field",
            },
            Param { name: "reason", kind: ParamKind::Text, required: true, summary: "Why the finding is accepted, 1 to 500 characters on one line" },
        ],
    },
    Command {
        id: erc::waivers::REMOVE,
        title: "Remove ERC Waiver",
        summary: "Remove one waiver in one undo step, so its finding counts again.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "finding",
                kind: ParamKind::ErcFinding,
                required: true,
                summary: "The id of a waived entry, or the finding of a stale waiver, from schematic.run_erc",
            },
        ],
    },
    Command {
        id: no_connect::SET,
        title: "Set No Connect",
        summary: "Set/remove intentional disconnection on logical pins or dangling wire ends. Give exactly one of target or targets; a targets list is all or nothing, one revision and one undo step, and a refusal names the offending targets[index]. Targets already in the requested state, including repeats and marked pins whose appearance or type has since changed, are left unchanged. Wiring remains unchanged; placed marks block new wires, while existing incompatible connections remain checkable conflicts. Undoable.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "target",
                kind: ParamKind::PartTerminal,
                required: false,
                summary: "Logical {part, terminal} address or {junction} wire-end identity; omit when giving targets",
            },
            Param {
                name: "targets",
                kind: ParamKind::NoConnectTargets,
                required: false,
                summary: "List of {part, terminal} or {junction} targets, all set to the same marked state in one undo step; omit when giving target",
            },
            Param {
                name: "marked",
                kind: ParamKind::Flag,
                required: true,
                summary: "True authors intent using the current pin type; false removes existing intent",
            },
        ],
    },
    Command {
        id: no_connect::CHECK,
        title: "Check No Connects",
        summary: "Read-only check for unmarked unconnected pins, dangling wire ends and connected, missing or incompatible no-connect intent. Full power/type ERC remains separate.",
        params: &[],
    },
    Command {
        id: erc::RUN,
        title: "Run ERC",
        summary: "Run all electrical rules on the current revision. Keep the result as the session's ERC report. Read-only: no project edit or undo step. The first rule is the no-connect check, with its existing finding keys.",
        params: &[
            Param { name: "strict", kind: ParamKind::StrictErc, required: false, summary: "Also warn about passive-only nets. Defaults to false." },
            Param {
                name: "severities",
                required: false,
                kind: ParamKind::ErcSeverities,
                summary: "Severity per configurable rule: lone_global_label is ignore (default), warning or error",
            },
        ],
    },
    Command {
        id: erc::REPORT,
        title: "ERC Report",
        summary: "Read the latest ERC report. A report from an older revision is stale and returns no findings, along with the previous strict mode, severities and rerun_params, until schematic.run_erc runs again.",
        params: &[],
    },
    Command {
        id: erc::power_tree::POWER_TREE,
        title: "Power Tree",
        summary: "Inspect the read-only schematic power tree. Uses declared pin electrical types, working-voltage rules and pinned part supply ranges; never guesses roles from names.",
        params: &[],
    },
    Command {
        id: schematic::overlaps::CHECK,
        title: "Check Symbol Overlaps",
        summary: "Read-only check grouping symbols whose drawings overlap on each sheet, by the editor's overlap badge rule. Pin leads, fields and drawing text extents are excluded. Edits nothing.",
        params: &[],
    },
    Command {
        id: clipboard_text::LABELS,
        title: "Prepare net-name text paste",
        summary: "Convert 1–256 plain net-name lines into a portable fragment, without editing. Labels are electrical, with explicit scope and spacing.",
        params: &[
            EXPECTED_REVISION,
            PASTE_STYLE,
            Param { name: "text", required: true, kind: ParamKind::ExternalText, summary: "Plain net-name lines, one column" },
            Param { name: "spacing_nm", required: true, kind: ParamKind::Coordinate, summary: "Positive vertical label spacing in nanometers" },
            Param { name: "net_name_suffix", required: false, kind: ParamKind::Text, summary: "Suffix added to every prepared net name" },
        ],
    },
    Command {
        id: clipboard_text::OUTLINE,
        title: "Prepare outline coordinate paste",
        summary: "Convert a numeric CSV/TSV X/Y table into a portable Board Outline polyline, with explicit units and optional Y inversion. Does not edit the destination or its setup.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "text",
                required: true,
                kind: ParamKind::ExternalText,
                summary: "Two-column numeric CSV/TSV, optional x/y or unit-qualified header",
            },
            Param {
                name: "units",
                required: true,
                kind: ParamKind::ClipboardUnits,
                summary: "Source mm or mil; must match any unit-qualified header",
            },
            Param {
                name: "closed",
                required: true,
                kind: ParamKind::CreateBoard,
                summary: "Close the outline; a repeated final point is normalized",
            },
            Param { name: "invert_y", required: false, kind: ParamKind::CreateBoard, summary: "Invert source Y coordinates before placement" },
        ],
    },
    Command {
        id: board::clipboard::COPY,
        title: "Copy PCB items",
        summary: "Export selected physical objects with their pinned logical/package context, without editing.",
        params: &[BOARD, EXPECTED_REVISION, Param { name: "items", required: true, kind: ParamKind::BoardSelection, summary: "Physical object IDs" }],
    },
    Command {
        id: board::clipboard::CUT,
        title: "Cut PCB items",
        summary: "Copy and remove physical objects in one edit; logical components and package history remain.",
        params: &[BOARD, EXPECTED_REVISION, Param { name: "items", required: true, kind: ParamKind::BoardSelection, summary: "Physical object IDs" }],
    },
    Command {
        id: board::movement::MOVE_ITEMS,
        title: "Move PCB items",
        summary: "Move selected board items atomically. Can preserve direct pad, track and via contacts. On boards with circular tracks, contact-preserving moves are refused, and so is a footprint with a circular track end on one of its pads.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "items", required: true, kind: ParamKind::BoardSelection, summary: "Physical object IDs" },
            Param { name: "dx_nm", required: true, kind: ParamKind::Displacement, summary: "Horizontal displacement in nanometers" },
            Param { name: "dy_nm", required: true, kind: ParamKind::Displacement, summary: "Vertical displacement in nanometers" },
            board::movement::PRESERVE_CONTACTS,
        ],
    },
    Command {
        id: board::clipboard::DELETE,
        title: "Delete PCB items",
        summary: "Remove a mixed physical selection in one undo step without deleting logical components.",
        params: &[BOARD, EXPECTED_REVISION, Param { name: "items", required: true, kind: ParamKind::BoardSelection, summary: "Physical object IDs" }],
    },
    Command {
        id: board::clipboard::PASTE,
        title: "Paste PCB items",
        summary: "Paste board items atomically. Places physical geometry with explicit component reuse or new counterparts on chosen schematic sheets in one undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            SYMBOL_X,
            SYMBOL_Y,
            NET_ROTATION,
            Param {
                name: "text",
                required: true,
                kind: ParamKind::ClipboardText,
                summary: "Native board clipboard UTF-8 envelope: /1, /2, /3, /4, /7, /8, /9, /11, /12, /13 or /14",
            },
            Param {
                name: "reuse_components",
                required: false,
                kind: ParamKind::CreateBoard,
                summary: "Reuse compatible unplaced source components on their original project/board instead of duplicating",
            },
            Param {
                name: "schematic_targets",
                required: false,
                kind: ParamKind::SchematicPasteTargets,
                summary: "Required for duplication: source sheet UUID to destination sheet/anchor",
            },
            Param {
                name: "layers",
                required: false,
                kind: ParamKind::ClipboardLayers,
                summary: "Explicit compatible source/destination layer UUID mapping; ambiguous roles require a choice",
            },
            Param {
                name: "references",
                required: false,
                kind: ParamKind::ReferencePolicy,
                summary: "renumber (default) or preserve; only for new counterparts",
            },
            Param {
                name: "net_name_suffix",
                required: false,
                kind: ParamKind::Text,
                summary: "Suffix for new counterparts' named nets; unavailable with reuse",
            },
        ],
    },
    Command {
        id: clipboard::blocks::CAPTURE,
        title: "Capture Reusable Block",
        summary: "Capture a sheet or selection as a .pcblock document. The standalone document is returned without changing the project.",
        params: &[
            Param { name: "name", required: true, kind: ParamKind::Text, summary: "Reusable block display name" },
            Param { required: false, ..ITEMS },
            CLIPBOARD_OBJECTS,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: clipboard::blocks::INSERT,
        title: "Insert Reusable Block",
        summary: "Preview or insert a saved .pcblock document. Inserted parts get fresh references and isolated local nets, retaining the block's interfaces.",
        params: &[
            Param { name: "text", required: true, kind: ParamKind::ClipboardText, summary: "Reusable-block .pcblock (pcbcraft-block/1) UTF-8 text" },
            SYMBOL_X,
            SYMBOL_Y,
            EXPECTED_REVISION,
            Param {
                name: "dry_run",
                required: false,
                kind: ParamKind::Flag,
                summary: "Return the proposed references, nets, ports, sheets, texts and counts without editing",
            },
        ],
    },
    Command {
        id: clipboard::COPY,
        title: "Copy",
        summary: "Export selected schematic objects as a portable native clipboard fragment; no project change.",
        params: &[ITEMS, EXPECTED_REVISION, CLIPBOARD_OBJECTS],
    },
    Command {
        id: clipboard::CUT,
        title: "Cut",
        summary: "Copy selected objects and remove them in one edit, preserving other incident wires as dangling routes.",
        params: &[ITEMS, EXPECTED_REVISION, CLIPBOARD_OBJECTS],
    },
    Command {
        id: clipboard::PASTE,
        title: "Paste",
        summary: "Paste a portable schematic fragment with fresh identities in one undo step.",
        params: &[
            Param {
                name: "text",
                required: true,
                kind: ParamKind::ClipboardText,
                summary: "Schematic UTF-8 clipboard envelope in format 1, 2, 3, 6, 7, 8 or 10",
            },
            SYMBOL_X,
            SYMBOL_Y,
            EXPECTED_REVISION,
            Param {
                name: "reuse_sheets",
                required: false,
                kind: ParamKind::CreateBoard,
                summary: "Relocate eligible original unparented child sheets after Cut; their current content is retained",
            },
            NET_ROTATION,
            Param {
                name: "references",
                required: false,
                kind: ParamKind::ReferencePolicy,
                summary: "renumber (default) or preserve; collisions reject the entire paste",
            },
            Param {
                name: "net_name_suffix",
                required: false,
                kind: ParamKind::Text,
                summary: "Append to copied label/power names to isolate named nets",
            },
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
        ],
    },
    Command {
        id: hierarchy::RESIZE_SHEET,
        title: "Resize Sheet Symbol",
        summary: "Resize a sheet rectangle and its fixed interface anchors in one undo step; refuse sizes that cut through pins.",
        params: &[
            HIERARCHY_OBJECT,
            ANCHOR_X,
            ANCHOR_Y,
            Param { required: true, name: "width_nm", summary: "Sheet width in nanometers", kind: ParamKind::SheetExtent },
            Param { required: true, name: "height_nm", summary: "Sheet height in nanometers", kind: ParamKind::SheetExtent },
            EXPECTED_REVISION,
            JOIN_NETS,
        ],
    },
    Command {
        id: hierarchy::CREATE_CHILD,
        title: "New Hierarchical Sheet",
        summary: "Create a child sheet and place its parent symbol as one undo step.",
        params: &[sheets::SHEET_NAME, ANCHOR_X, ANCHOR_Y, EXPECTED_REVISION],
    },
    Command {
        id: hierarchy::PLACE_SHEET,
        title: "Place Hierarchical Sheet",
        summary: "Place an existing unparented sheet as a child; cycles and reuse are rejected. Undoable.",
        params: &[
            Param { required: true, name: "child", summary: "Child sheet UUID", kind: ParamKind::SheetId },
            ANCHOR_X,
            ANCHOR_Y,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: hierarchy::MOVE_SHEET,
        title: "Move Sheet Symbol",
        summary: "Move a sheet symbol and its connected pins. Undoable.",
        params: &[HIERARCHY_OBJECT, ANCHOR_X, ANCHOR_Y, EXPECTED_REVISION, JOIN_NETS],
    },
    Command {
        id: hierarchy::MOVE_SHEET_PIN,
        title: "Move Sheet Pin",
        summary: "Move a sheet pin to the nearest grid point on its sheet symbol's outline, on any edge; attached wires follow. Refuses corners, points off the outline and occupied points. Undoable.",
        params: &[
            Param { required: true, name: "id", summary: "Sheet-symbol ID from inspection", kind: ParamKind::HierarchyId },
            Param {
                required: true,
                name: "pin",
                summary: "The pin's label ID (its `sheet_pin` endpoint in inspection)",
                kind: ParamKind::SheetPinId,
            },
            Param {
                required: true,
                name: "x_nm",
                summary: "Target X in nanometers on the outline, snapped to the grid",
                kind: ParamKind::Coordinate,
            },
            Param {
                required: true,
                name: "y_nm",
                summary: "Target Y in nanometers on the outline, snapped to the grid",
                kind: ParamKind::Coordinate,
            },
            EXPECTED_REVISION,
            JOIN_NETS,
        ],
    },
    Command {
        id: hierarchy::REMOVE_SHEET,
        title: "Remove Sheet Symbol",
        summary: "Detach a child to the project root; remove parent wires attached to its pins. Child contents are retained. Undoable.",
        params: &[HIERARCHY_OBJECT, EXPECTED_REVISION],
    },
    Command {
        id: net_labels::ADD,
        title: "Place Net Label",
        summary: "Place a local, global or bus text label. Matching names connect by scope; a local or global label on a pin or wire connects at its anchor. A bus label such as D[0..7] names members D0 to D7, each joining that name's net on the same sheet. Undoable.",
        params: &[
            NET_NAME,
            NET_STYLE,
            LABEL_SHAPE,
            ANCHOR_X,
            ANCHOR_Y,
            NET_ROTATION,
            Param {
                name: "text",
                required: false,
                kind: ParamKind::TextLayout,
                summary: "Optional net-name appearance; omission preserves existing text",
            },
            LABEL_DRY_RUN,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: net_labels::SET,
        title: "Edit Net Label",
        summary: "Edit a named anchor's properties or position. With keep_connected, carry touching wires independent of placement order. One undo step.",
        params: &[
            NET_OBJECT,
            NET_NAME,
            NET_STYLE,
            LABEL_SHAPE,
            ANCHOR_X,
            ANCHOR_Y,
            NET_ROTATION,
            Param {
                name: "keep_connected",
                required: false,
                kind: ParamKind::KeepConnected,
                summary: "Carry touching wires when moving the anchor, independent of placement order; default false",
            },
            AUTO_HEAL,
            Param {
                name: "text",
                required: false,
                kind: ParamKind::TextLayout,
                summary: "Optional net-name appearance; omission preserves existing text",
            },
            LABEL_DRY_RUN,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: net_labels::bus::INSPECT,
        title: "Inspect Bus Members",
        summary: "List one bus label's member nets in range order on its sheet.",
        params: &[
            NET_OBJECT,
            Param { name: "sheet", kind: ParamKind::SheetId, required: false, summary: "Sheet UUID; required when the project has multiple sheets." },
        ],
    },
    Command {
        id: net_labels::DELETE,
        title: "Delete Net Label",
        summary: "Remove a named anchor and its directly attached wires. Undoable.",
        params: &[NET_OBJECT, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: sheet_text::ADD,
        title: "Place Text",
        summary: "Place a free text note of one or more lines on a sheet. Text has no electrical meaning. Undoable.",
        params: &[TEXT_BODY, ANCHOR_X, ANCHOR_Y, TEXT_ROTATION, TEXT_HEIGHT, TEXT_ALIGN, EXPECTED_REVISION],
    },
    Command {
        id: sheet_text::SET,
        title: "Edit Text",
        summary: "Edit a text note's text, appearance, rotation or position. Omitted appearance is kept. One undo step.",
        params: &[TEXT_OBJECT, TEXT_BODY, ANCHOR_X, ANCHOR_Y, TEXT_ROTATION, TEXT_HEIGHT, TEXT_ALIGN, EXPECTED_REVISION],
    },
    Command { id: sheet_text::DELETE, title: "Delete Text", summary: "Remove a text note. Undoable.", params: &[TEXT_OBJECT, EXPECTED_REVISION] },
    Command {
        id: sheet_graphics::ADD,
        title: "Draw Line or Rectangle",
        summary: "Draw a standalone line or rectangle on a sheet. Drawings have no electrical meaning: they never connect to wires, pins or junctions. Undoable.",
        params: &[GRAPHIC_SHAPE, GRAPHIC_STROKE, GRAPHIC_STYLE, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: sheet_graphics::SET,
        title: "Edit Drawing",
        summary: "Change a drawing's points or corners, line width or line style. Omitted properties are kept. One undo step.",
        params: &[GRAPHIC_OBJECT, GRAPHIC_EDIT_SHAPE, GRAPHIC_STROKE, GRAPHIC_STYLE, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: sheet_graphics::DELETE,
        title: "Delete Drawing",
        summary: "Remove a standalone line or rectangle. Undoable.",
        params: &[GRAPHIC_OBJECT, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::DRAW,
        title: "Draw Bus",
        summary: "Draw a bus. Touching buses join; a bus label names one. Joins no net. Undoable.",
        params: &[BUS_POINTS, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::SET,
        title: "Edit Bus",
        summary: "Move or reshape a bus by its points. Undoable.",
        params: &[BUS_OBJECT, BUS_POINTS, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::DELETE,
        title: "Delete Bus",
        summary: "Remove a bus. Its entries stay. Undoable.",
        params: &[BUS_OBJECT, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::PLACE_ENTRY,
        title: "Place Bus Entry",
        summary: "Place a bus entry. It is a 45° stub from a bus point to a wire end; the wire's net label picks the member. Undoable.",
        params: &[ANCHOR_X, ANCHOR_Y, BUS_ENTRY_DIRECTION, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::SET_ENTRY,
        title: "Edit Bus Entry",
        summary: "Move or turn a bus entry. Undoable.",
        params: &[BUS_ENTRY_OBJECT, ANCHOR_X, ANCHOR_Y, BUS_ENTRY_NEW_DIRECTION, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::DELETE_ENTRY,
        title: "Delete Bus Entry",
        summary: "Remove a bus entry. Undoable.",
        params: &[BUS_ENTRY_OBJECT, LABEL_DRY_RUN, EXPECTED_REVISION],
    },
    Command {
        id: buses::INSPECT,
        title: "Inspect Buses",
        summary: "Inspect a sheet's buses. Lists entries, names and members, and what each entry reaches or why not.",
        params: &[],
    },
    Command {
        id: schematic::sheet_inspect::INSPECT_SHEET,
        title: "Inspect Sheet",
        summary: "List one sheet's symbols, wires, junctions, labels, sheet symbols, buses, bus entries, texts and drawings, optionally only those meeting a rectangle, as project inspection reports them. Replies are paged by records and bytes; a continuation names the revision it belongs to. Edits nothing.",
        params: &[
            Param {
                name: "bounds",
                required: false,
                summary: "Sheet rectangle {min, max} in integer nanometres, edges included; omit for the whole sheet",
                kind: ParamKind::RegionBounds,
            },
            Param { name: "kinds", required: false, summary: "Item kinds to list; omit for all", kind: ParamKind::SheetKinds },
            Param {
                name: "offset",
                required: false,
                summary: "First record of the page, from a previous page's next.offset; default 0",
                kind: ParamKind::PageOffset,
            },
            Param { name: "limit", required: false, summary: "Most records in the page, default 200", kind: ParamKind::PageLimit },
            Param {
                name: "max_bytes",
                required: false,
                summary: "Most serialized record bytes in the page, default 32000",
                kind: ParamKind::PageBytes,
            },
            Param {
                name: "expected_revision",
                required: false,
                summary: "Revision of the page being continued; required with a nonzero offset",
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: hierarchy::ADD_LABEL,
        title: "Add Hierarchical Label",
        summary: "Add a child interface label and synchronized parent pin. Undoable.",
        params: &[INTERFACE_NAME, DIRECTION, ANCHOR_X, ANCHOR_Y, LABEL_ORIENTATION, EXPECTED_REVISION],
    },
    Command {
        id: hierarchy::EDIT_LABEL,
        title: "Edit Hierarchical Label",
        summary: "Rename, change direction or orientation, or move a hierarchical label and its parent pin. Undoable.",
        params: &[HIERARCHY_OBJECT, INTERFACE_NAME, DIRECTION, ANCHOR_X, ANCHOR_Y, LABEL_ORIENTATION, AUTO_HEAL, EXPECTED_REVISION],
    },
    Command {
        id: hierarchy::DELETE_LABEL,
        title: "Delete Hierarchical Label",
        summary: "Remove a label, parent pin and wires directly attached to either. Undoable.",
        params: &[HIERARCHY_OBJECT, EXPECTED_REVISION],
    },
    Command {
        id: "project.new",
        title: "New Project",
        summary: "Start a new empty project, named Untitled unless a name is given, replacing the open one. Undoable.",
        params: &[
            NEW_NAME,
            Param {
                name: "create_board",
                kind: ParamKind::CreateBoard,
                required: false,
                summary: "Explicitly create the first PCB along with this project; defaults to schematic-only.",
            },
        ],
    },
    Command {
        id: altium_import::IMPORT,
        title: "Import Altium ASCII Schematic",
        summary: "Import one Altium ASCII schematic. Replaces the open project after validation. Reports omissions and refuses ambiguous connectivity. Undoable. Headless sessions only.",
        params: &[
            NEW_NAME,
            Param { name: "text", kind: ParamKind::AltiumSchematicText, required: true, summary: "The ASCII schematic's UTF-8 text, at most 8 MiB" },
        ],
    },
    Command {
        id: kicad_import::IMPORT,
        title: "Import KiCad Schematic",
        summary: "Replace the open project with one converted from a self-contained KiCad 6-10 schematic (.kicad_sch text). Refuses, with reasons, anything that would change its connections; reports what it left out. Undoable. Headless sessions only.",
        params: &[
            NEW_NAME,
            Param { name: "text", kind: ParamKind::KicadSchematicText, required: true, summary: "The schematic file's UTF-8 text, at most 8 MiB" },
        ],
    },
    Command {
        id: easyeda_import::IMPORT,
        title: "Import EasyEDA Pro Board",
        summary: "Replace the open project with a new board project converted from an EasyEDA Pro PCB row database (.epru text), or, when the text has schematic pages and no PCB, a schematic project with one sheet per page. Supported pads, tracks, vias, outline, silkscreen and process artwork, or symbols, wires and power symbols, become native objects; unsupported data is refused with addressed reasons or reported. Undoable. Headless sessions only.",
        params: &[
            NEW_NAME,
            Param {
                name: "text",
                kind: ParamKind::EasyedaBoardText,
                required: false,
                summary: "The .epru row database UTF-8 text, at most 8 MiB; give this or archive",
            },
            Param {
                name: "archive",
                kind: ParamKind::EasyedaArchive,
                required: false,
                summary: "An .epro2 project archive as base64, at most 8 MiB decoded; give this or text",
            },
        ],
    },
    Command {
        id: board::identity::CREATE_BOARD,
        title: "Create Board",
        summary: "Create the first physical board, optionally adopting validated setup and silkscreen drafts in the same undo step. Without setup the board has no copper layers: the reply's next field names pcb.initialize_board_setup, needed before tracks, zones or footprints that require a stackup.",
        params: &[
            NEW_BOARD_NAME,
            Param {
                required: false,
                name: "setup",
                summary: "Complete setup draft to adopt atomically with board creation",
                kind: ParamKind::BoardSetup,
            },
            Param {
                required: false,
                name: "silkscreen",
                summary: "Board print settings to adopt atomically with creation",
                kind: ParamKind::SilkscreenSettings,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: sheets::CREATE_SHEET,
        title: "New Sheet",
        summary: "Create an empty flat sheet. Undoable.",
        params: &[sheets::SHEET_NAME, EXPECTED_REVISION],
    },
    Command {
        id: sheets::RENAME_SHEET,
        title: "Rename Sheet",
        summary: "Rename an explicitly addressed sheet. Undoable.",
        params: &[sheets::SHEET, sheets::SHEET_NAME, EXPECTED_REVISION],
    },
    Command {
        id: sheets::page::SET_PAGE,
        title: "Page Setup",
        summary: "Set a sheet's paper size and orientation. The paper's top-left corner stays put unless `at` moves it; nothing on the sheet moves. Undoable.",
        params: &[sheets::SHEET, sheets::page::PAPER, sheets::page::ORIENTATION, sheets::page::AT, EXPECTED_REVISION],
    },
    Command {
        id: sheets::page::SET_TEMPLATE,
        title: "Sheet Frame",
        summary: "Choose a sheet's frame template from template.list, or null for a plain border. The frame's title block shows the sheet's parameters. Undoable.",
        params: &[sheets::SHEET, sheets::page::TEMPLATE, EXPECTED_REVISION],
    },
    Command {
        id: sheets::page::LIST_TEMPLATES,
        title: "List Sheet Templates",
        summary: "List the frame templates a sheet can use, with the library, name and revision sheet.set_template takes.",
        params: &[],
    },
    Command {
        id: simulation_setup::SET_SETUP,
        title: "Set Simulation Setup",
        summary: "Replace a sheet’s authored analysis settings, probes and playback speed. An empty configuration restores defaults. Undoable.",
        params: &[
            sheets::SHEET,
            Param {
                name: "configuration",
                required: true,
                kind: ParamKind::SimulationSetup,
                summary: "Complete Simulation configuration. Omitted fields use defaults.",
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: parameters::SET,
        title: "Set Parameter",
        summary: "Set, rename or remove a project or sheet parameter that texts show as @project.Name, @sheet.Name or ${name}. Null removes; a removed standard sheet parameter returns to its default. Undoable.",
        params: &[parameters::SCOPE, parameters::SHEET, parameters::NAME, parameters::VALUE, parameters::RENAME, EXPECTED_REVISION],
    },
    Command {
        id: parameters::LIST,
        title: "List Parameters",
        summary: "List a project's or sheet's own parameters and every offered one with its unresolved value and source (built_in, default or own).",
        params: &[parameters::SCOPE, parameters::SHEET],
    },
    Command {
        id: parameters::RESOLVE,
        title: "Resolve Parameters",
        summary: "Resolve @project, @sheet, @instance and ${variable} references in a text as the given sheet shows it; unknown ones stay as typed and are listed.",
        params: &[parameters::TEXT, parameters::SHEET],
    },
    Command {
        id: sheets::DELETE_SHEET,
        title: "Delete Sheet",
        summary: "Delete a sheet, its placements and wires, and unused components. With an accepted baseline, retain their footprints pending review; otherwise remove them. Retain at least one sheet. Undoable.",
        params: &[sheets::SHEET, EXPECTED_REVISION],
    },
    Command { id: "project.rename", title: "Rename Project", summary: "Change the open project's name.", params: &[NAME] },
    Command {
        id: netlist::EXPORT_NETLIST,
        title: "Export Netlist",
        summary: "Export the schematic netlist as JSON. Includes every component, logical terminal, and net across all sheets, with persistent net IDs and terminals. Edits nothing; execute returns the file's name and text and any findings.",
        params: &[Param {
            name: "dry_run",
            required: false,
            summary: "True returns the file name and findings without the file text",
            kind: ParamKind::Flag,
        }],
    },
    Command {
        id: netlist::COMPARE_NETLIST,
        title: "Compare Netlist",
        summary: "Read a netlist file back and compare it with what the open project exports now: the project netlist, or the named board's accepted netlist for a board file. Or pass `inputs` instead: 2 to 8 netlist files or the open project, each compared with the first. Terminals are matched by part and terminal, never by net name or position; execute returns whether they match, the counts on both sides, connectivity differences (such as a terminal on another net), notes for annotation or net-metadata changes and net_changes for paired nets. A full report also lists every net and terminal with a status per input. With `pin_map` and two inputs, compare only the declared pin pairs by exact net display name. Edits nothing.",
        params: &[
            Param {
                name: "netlist",
                required: false,
                summary: "The netlist document's text, as project.export_netlist or pcb.export_netlist writes it; compared with the open project. Give this or `inputs`",
                kind: ParamKind::NetlistText,
            },
            Param {
                name: "inputs",
                required: false,
                summary: "2 to 8 inputs, each \"open\" or {\"netlist\": text}; the first is the reference the others are compared with. Give this or `netlist`",
                kind: ParamKind::NetlistInputs,
            },
            Param {
                name: "report",
                required: false,
                summary: "summary (the default) or full, which adds every net with its terminals and a same, differs or missing status per input",
                kind: ParamKind::NetlistReport,
            },
            Param {
                name: "pin_map",
                required: false,
                summary: "1 to 16384 {reference, twin} pin pairs for a two-input mirrored-twin comparison by exact net display name; not combinable with report: \"full\" or more than two inputs",
                kind: ParamKind::NetlistPinMap,
            },
        ],
    },
    Command {
        id: PLACE_RESISTOR,
        title: "Place Resistor",
        summary: "Compatibility command for the starter library's 1k resistor. Use schematic.place_symbol for new calls. Undoable.",
        params: &[PLACE_X, PLACE_Y, EXPECTED_REVISION, AUTO_HEAL, CONNECT_TOUCHING_PINS, JOIN_NETS],
    },
    Command {
        id: PLACE_SYMBOL,
        title: "Place Symbol",
        summary: "Place a native symbol on the open schematic. Explicit library selections require library, definition_revision and definition_digest from library.search. Undoable.",
        params: &[
            Param { required: true, name: "definition", summary: "Native symbol item ID", kind: ParamKind::SymbolDefinition },
            Param {
                required: false,
                name: "definition_digest",
                summary: "SHA-256 digest from library.search; required for explicit library selections",
                kind: ParamKind::LibraryDigest,
            },
            Param { required: false, name: "library", summary: "Native library ID; omit for Basic components", kind: ParamKind::LibrarySource },
            Param {
                required: false,
                name: "definition_revision",
                summary: "Exact loaded symbol revision; required for explicit library selections",
                kind: ParamKind::DefinitionRevision,
            },
            Param { required: false, name: "unit", summary: "Unit ID; defaults to the first native unit", kind: ParamKind::LibrarySource },
            Param { required: false, name: "rotation", summary: "Counterclockwise degrees; defaults to 0", kind: ParamKind::Rotation },
            Param { required: false, name: "value", summary: "Initial editable component Value; defaults to the definition", kind: ParamKind::Text },
            PLACE_X,
            PLACE_Y,
            EXPECTED_REVISION,
            AUTO_HEAL,
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
        ],
    },
    Command {
        id: COMPLETE_PACKAGES,
        title: "Complete packages",
        summary: "Fit equivalent loose units into open package slots without changing connectivity. No change unless sheet or project scope is selected. Undoable.",
        params: &[
            Param {
                required: false,
                name: "scope",
                summary: "None (default), the addressed sheet, or the whole project",
                kind: ParamKind::PackageScope,
            },
            Param {
                required: false,
                name: "sheet",
                summary: "Sheet UUID for sheet scope; required in a multi-sheet project",
                kind: ParamKind::SheetId,
            },
            Param { required: false, name: "dry_run", summary: "Report the transfers without applying them", kind: ParamKind::Flag },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: schematic::swap_units::SWAP_UNITS,
        title: "Swap Units",
        summary: "Exchange two placed units of one component that its symbol declares equivalent in swap_groups. Drawings and wires stay in place; the physical pins behind them change. Reports each changed pin with its footprint pads and net. Refused for a locked designator, and for a no-connect mark or selected alternate function on a pin that would change. dry_run returns the same report without editing. Review the board side with Update PCB. One undo step.",
        params: &[
            SYMBOL,
            Param { required: true, name: "with", summary: "Symbol ID of the other unit, on any sheet", kind: ParamKind::SymbolId },
            Param {
                required: false,
                name: "dry_run",
                summary: "Report the pin changes without editing the project or history",
                kind: ParamKind::Flag,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PLACE_UNIT,
        title: "Place Part Unit",
        summary: "Place an unplaced unit of an existing part using its pinned definition, including on another sheet. Shares reference, value and footprint. Undoable.",
        params: &[
            Param { required: true, name: "component", summary: "Existing part instance ID from schematic inspection", kind: ParamKind::Text },
            Param { required: true, name: "unit", summary: "Unplaced unit ID from the pinned symbol definition", kind: ParamKind::LibrarySource },
            Param { required: false, name: "rotation", summary: "Counterclockwise degrees; defaults to 0", kind: ParamKind::Rotation },
            PLACE_X,
            PLACE_Y,
            EXPECTED_REVISION,
            AUTO_HEAL,
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
        ],
    },
    Command {
        id: DRAW_WIRE,
        title: "Draw Wire",
        summary: "Draw an orthogonal wire with explicit endpoint identities and bends. One undoable edit. The reply's wire_changes lists created wire IDs, split wires with the IDs that replaced them, and changed or removed wire IDs on that sheet.",
        params: &[
            Param {
                required: true,
                name: "from",
                summary: "Existing endpoint, explicit wire/at target, or new free point",
                kind: ParamKind::WireAnchor,
            },
            Param {
                required: true,
                name: "to",
                summary: "Existing endpoint, explicit wire/at target, or new free point",
                kind: ParamKind::WireAnchor,
            },
            Param { required: true, name: "bends", summary: "Intermediate orthogonal route points, excluding endpoints", kind: ParamKind::WireBends },
            EXPECTED_REVISION,
            AUTO_HEAL,
        ],
    },
    Command {
        id: DELETE_WIRE,
        title: "Delete Wire",
        summary: "Delete one wire and unused free endpoints. Undoable.",
        params: &[WIRE, EXPECTED_REVISION],
    },
    Command {
        id: SLICE_WIRE,
        title: "Slice Wire",
        summary: "Split a wire at a point on its route into two wires joined by a new junction. Connections are unchanged. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "at", summary: "Point on the wire's drawn route, not at either end", kind: ParamKind::Point },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: JOIN_WIRES,
        title: "Join Crossing Wires",
        summary: "Join two crossing wires with one new junction; both keep their geometry and nearby crossings stay separate. Refused before any edit when the wires do not cross at exactly one ordinary point (or at `at`), another wire or pin is there, or both nets carry different authored names. Returns the point, both wires and their nets; dry_run returns the same report without editing. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "other", summary: "The second wire ID from inspection", kind: ParamKind::WireId },
            Param {
                required: false,
                name: "at",
                summary: "The crossing to join, needed when the wires cross more than once",
                kind: ParamKind::Point,
            },
            Param {
                required: false,
                name: "dry_run",
                summary: "Check and describe the join without editing the project or history",
                kind: ParamKind::Flag,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: BREAK_WIRE,
        title: "Break Wire",
        summary: "Detach the selected straight leg from neighboring legs, pins and shared junctions at either end. Already-free ends stay free and all geometry stays put. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "at", summary: "Point inside one leg of the wire's drawn route, not on a corner", kind: ParamKind::Point },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: DELETE_WIRE_SEGMENT,
        title: "Delete Wire Segment",
        summary: "Delete the straight wire leg containing a point, keeping the rest of the route; the cut ends become free endpoints. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "at", summary: "Point inside one leg of the wire's drawn route, not on a corner", kind: ParamKind::Point },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: INSPECT_JUNCTION,
        title: "Inspect Junction",
        summary: "List the wire branches meeting at a junction. Each branch shows its heading and far end. With a wire, preview what stays connected and what separates if that branch is detached. Read-only.",
        params: &[
            Param { required: true, name: "junction", summary: "Junction ID from inspection", kind: ParamKind::JunctionId },
            Param { required: false, name: "wire", summary: "Wire ID of the branch to preview detaching", kind: ParamKind::WireId },
            Param { required: false, ..JUNCTION_REVISION },
        ],
    },
    Command {
        id: DETACH_JUNCTION_BRANCH,
        title: "Detach Junction Branch",
        summary: "Detach one wire end from a schematic junction. The chosen end gets its own free endpoint at the same point. The wire keeps its far end, the junction keeps its other branches, and nothing moves. Needs two or more wire ends at the junction. Undoable.",
        params: &[
            Param { required: true, name: "junction", summary: "Junction ID from inspection", kind: ParamKind::JunctionId },
            Param { required: true, name: "wire", summary: "Wire ID of the branch to detach; it must end at the junction", kind: ParamKind::WireId },
            JUNCTION_REVISION,
        ],
    },
    Command {
        id: MOVE_WIRE_SEGMENT,
        title: "Move Wire Segment",
        summary: "Move a detached straight wire in both axes, or slide a connected leg across its direction. Pins and shared junctions stay anchored. Positive overlaps heal; crossings stay separate. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "at", summary: "Point inside one leg of the wire's drawn route, not on a corner", kind: ParamKind::Point },
            Param {
                required: true,
                name: "to",
                summary: "Where that point goes; connected legs move only across the leg, detached straight wires move in both axes",
                kind: ParamKind::Point,
            },
            EXPECTED_REVISION,
            AUTO_HEAL,
            Param {
                required: false,
                name: "connect_ends",
                summary: "Free ends of this wire to join to exact stationary pin or wire contacts on drop",
                kind: ParamKind::Junctions,
            },
        ],
    },
    Command {
        id: MOVE_WIRE_CORNER,
        title: "Move Wire Corner",
        summary: "Move an interior wire corner; the two legs meeting there slide with it and the wire's endpoints stay put. Positive overlaps heal; crossings stay separate. Undoable.",
        params: &[
            WIRE,
            Param { required: true, name: "at", summary: "An interior corner of the wire's drawn route", kind: ParamKind::Point },
            Param { required: true, name: "to", summary: "The corner's new position", kind: ParamKind::Point },
            EXPECTED_REVISION,
            AUTO_HEAL,
        ],
    },
    Command {
        id: MOVE_JUNCTION,
        title: "Move Junction",
        summary: "Move a free endpoint or junction; the end leg of each attached wire slides to keep its direction. Exact pin contacts connect and positive overlaps heal. Undoable.",
        params: &[
            Param { required: true, name: "junction", summary: "Junction or free endpoint ID from inspection", kind: ParamKind::JunctionId },
            Param { required: true, name: "to", summary: "The new position", kind: ParamKind::Point },
            EXPECTED_REVISION,
            AUTO_HEAL,
        ],
    },
    Command {
        id: HEAL_WIRES,
        title: "Heal Wires",
        summary: "Heal selected wire routes, compatible overlaps and redundant junctions; connect exact pin contacts. Crossings stay separate. Undoable.",
        params: &[ITEMS, EXPECTED_REVISION],
    },
    Command {
        id: wire::cleanup::PREVIEW,
        title: "Preview Wire Cleanup",
        summary: "Preview rerouting selected wires without editing. Includes each changed route, the before-and-after totals for bends, crossings and length, the locked wires skipped, and the selected wires still through a symbol body or over a pin. Endpoints, junctions, locked and unselected wires stay fixed.",
        params: &[ITEMS, Param { required: false, ..EXPECTED_REVISION }],
    },
    Command {
        id: wire::cleanup::CLEAN_UP,
        title: "Clean Up Selected Wires",
        summary: "Reroute selected wires between their existing endpoints. Uses the previewed routes, clear of symbols, labels and other wires' contacts, with the lowest weighted cost of crossings, bends and length, and lists the locked wires skipped and the selected wires still through a symbol body or over a pin. The netlist, locked and unselected wires are unchanged. Undoable.",
        params: &[ITEMS, EXPECTED_REVISION],
    },
    Command {
        id: wire::lock::SET_WIRES_LOCKED,
        title: "Set Wire Lock",
        summary: "Lock or unlock the selected wires in one undo step. Clean Up Wires keeps locked wires exactly as drawn and reports them as skipped; other wire edits ignore the lock. Unknown wire IDs refuse the whole request.",
        params: &[
            Param { required: true, name: "items", summary: "Wire IDs from project inspection, and nothing else", kind: ParamKind::Selection },
            Param { name: "locked", required: true, summary: "True locks the wires; false unlocks them", kind: ParamKind::Locked },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: ATTACH_JUNCTION,
        title: "Attach Junction",
        summary: "Move a free endpoint or junction onto a pin, junction or wire/at target, connecting every attached route and healing overlaps. Undoable.",
        params: &[
            Param { required: true, name: "junction", summary: "Junction or free endpoint ID from inspection", kind: ParamKind::JunctionId },
            Param {
                required: true,
                name: "to",
                summary: "Existing terminal, junction or wire/at point to connect to",
                kind: ParamKind::WireEndpoint,
            },
            EXPECTED_REVISION,
            AUTO_HEAL,
        ],
    },
    Command {
        id: CONNECT_PINS,
        title: "Connect Pins",
        summary: "Join two existing schematic terminals. Undoable.",
        params: &[
            Param { required: true, name: "from", summary: "First symbol ID and terminal number from project inspection", kind: ParamKind::Terminal },
            Param { required: true, name: "to", summary: "Second symbol ID and terminal number from project inspection", kind: ParamKind::Terminal },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: wire::route::ROUTE_WIRE,
        title: "Route Wire",
        summary: "Join two existing schematic terminals with a wire routed on the grid around symbol bodies, sheet symbols and label text, never over another pin or label and never touching another wire; it may cross wires, which stay unconnected. Refused when no clear route exists near the pins. Returns the route with its bends, length, every crossing with the crossed wire and its net, and both terminals' nets, including whether it would join two differently named nets; dry_run returns the same report without editing. Undoable.",
        params: &[
            Param { required: true, name: "from", summary: "First symbol ID and terminal number from project inspection", kind: ParamKind::Terminal },
            Param { required: true, name: "to", summary: "Second symbol ID and terminal number from project inspection", kind: ParamKind::Terminal },
            Param {
                required: false,
                name: "dry_run",
                summary: "Plan and report the route without editing the project or history",
                kind: ParamKind::Flag,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: MOVE_SYMBOL,
        title: "Move Symbol",
        summary: "Move and optionally rotate a symbol, retaining attached wires by default. With disconnect, leave its wiring in place. Exact destination contacts still connect. Nets the move splits, joins or renames are reported. One undo step.",
        params: &[
            Param { required: true, name: "symbol", summary: "Placed symbol ID from project inspection", kind: ParamKind::SymbolId },
            SYMBOL_X,
            SYMBOL_Y,
            Param {
                required: false,
                name: "rotation",
                summary: "Counterclockwise degrees; omitted preserves the current orientation",
                kind: ParamKind::Rotation,
            },
            EXPECTED_REVISION,
            AUTO_HEAL,
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
            Param {
                required: false,
                name: "disconnect",
                summary: "Leave the old wires in place with free ends before moving the symbol",
                kind: ParamKind::Disconnect,
            },
            SCHEMATIC_MOVE_DRY_RUN,
        ],
    },
    Command {
        id: ROTATE_SYMBOL,
        title: "Rotate Symbol",
        summary: "Turn a symbol 90 degrees counterclockwise, or clockwise with clockwise. Its wires follow its pins. Nets the turn splits, joins or renames are reported. Undoable.",
        params: &[SYMBOL, EXPECTED_REVISION, TURN_CLOCKWISE, CONNECT_TOUCHING_PINS, JOIN_NETS, SCHEMATIC_MOVE_DRY_RUN],
    },
    Command {
        id: MIRROR_SYMBOL,
        title: "Mirror Symbol",
        summary: "Mirror a symbol about its center across the screen's horizontal or vertical axis, after its quarter-turn rotation. Attached wires follow its pins. Nets the mirror splits, joins or renames are reported. Undoable.",
        params: &[SYMBOL, MIRROR_AXIS, EXPECTED_REVISION, CONNECT_TOUCHING_PINS, JOIN_NETS, SCHEMATIC_MOVE_DRY_RUN],
    },
    Command {
        id: DELETE_SYMBOL,
        title: "Delete Symbol",
        summary: "Remove a symbol, its incident wires and unused component. With keep_wires, its wires stay as free-ended routes. With an accepted baseline, retain its footprint pending review; otherwise remove it. Undoable.",
        params: &[SYMBOL, EXPECTED_REVISION, KEEP_WIRES],
    },
    Command {
        id: annotation::APPLY,
        title: "Apply schematic annotation",
        summary: "Apply the latest reviewed annotation in one undo step. Refuses a stale or replaced token.",
        params: &[Param { required: true, name: "token", summary: "Token returned by annotate.preview in this session", kind: ParamKind::Text }],
    },
    Command {
        id: sheet_split::PREVIEW,
        title: "Preview Split to New Sheet",
        summary: "Preview moving selected objects to a new child sheet. Lists the symbols, part instances, wires and labels with their IDs, the boundary nets that become ports, and global or power nets that need none.",
        params: &[ITEMS, sheets::SHEET_NAME, Param { required: false, ..EXPECTED_REVISION }],
    },
    Command {
        id: sheet_split::SPLIT,
        title: "Move to New Sheet",
        summary: "Move selected objects to a new child sheet as one undo step. Symbols, part instances, wires, labels, buses and bus entries keep their IDs; each boundary net from the preview becomes a hierarchical label and sheet pin, so the netlist is unchanged. The sheet symbol goes at x_nm, y_nm, or where the moved objects were.",
        params: &[ITEMS, sheets::SHEET_NAME, Param { required: false, ..ANCHOR_X }, Param { required: false, ..ANCHOR_Y }, EXPECTED_REVISION],
    },
    Command {
        id: sheet_split::PREVIEW_MERGE,
        title: "Preview Merge into Parent Sheet",
        summary: "Preview merging a child sheet into its parent sheet. Read-only; the child must be a single-use sheet. Reports the symbols, part instances, wires and labels that move with their IDs, the ports removed, any placement offset applied when a child anchor coincides with a parent object (including coincident anchors split across the boundary), any sheet-local name or designator conflicts, any sheet parameters that moved notes would show differently, any child buses or bus entries (which the merge does not move), and any preparation refusal.",
        params: &[sheets::SHEET, Param { required: false, ..EXPECTED_REVISION }],
    },
    Command {
        id: sheet_split::MERGE,
        title: "Merge into Parent Sheet",
        summary: "Merge a child sheet into its parent as one undo step. The child must be a single-use sheet. Retained objects keep their IDs and terminal connectivity is preserved; child objects shift right when any child anchor coincides with a parent object (including coincident anchors split across the boundary), boundary ports and the sheet symbol are removed, wires attached to removed ports may be replaced, and a port-derived net name may be lost. Refuses root sheets, multi-use sheets, sheets with children, sheet-local name or designator conflicts, moved notes whose @sheet references would show a different value, child sheets with buses or bus entries (which it does not move), and merges that cannot preserve netlist or persistent net identity.",
        params: &[sheets::SHEET, EXPECTED_REVISION],
    },
    Command {
        id: annotation::PREVIEW,
        title: "Preview schematic annotation",
        summary: "Review reference designators without editing. Limit to a sheet or chosen parts; choose drawing order, anchor and sheet numbering; fill placeholders or renumber unlocked parts.",
        params: &[
            Param {
                required: false,
                name: "sheet",
                summary: "Limit to this sheet UUID; omission previews the whole project",
                kind: ParamKind::SheetId,
            },
            Param {
                required: false,
                name: "part_instances",
                summary: "Limit to these part instance IDs on any sheet; not combined with sheet",
                kind: ParamKind::PartIds,
            },
            Param {
                required: false,
                name: "options",
                summary: "Ordering, reference anchor, renumber mode and sheet numbering for this preview",
                kind: ParamKind::AnnotationOptions,
            },
            Param { required: false, ..EXPECTED_REVISION },
        ],
    },
    Command {
        id: SET_SYMBOL_FIELDS,
        title: "Edit Symbol Fields",
        summary: "Edit symbol fields and their appearance or placement. Accepts reference, value, designator lock, metadata, appearance, and placement together. Supply at least one field; omitted fields stay unchanged. Attached wires follow center changes. References remain unique. Undoable.",
        params: &[
            SYMBOL,
            Param {
                required: false,
                name: "reference",
                summary: "Reference designator, such as R7; omission preserves the current reference",
                kind: ParamKind::Text,
            },
            Param {
                required: false,
                name: "value",
                summary: "Value text, such as 4.7k; omission preserves the current value",
                kind: ParamKind::Text,
            },
            Param {
                required: false,
                name: "designator_locked",
                summary: "Protect the designator during automatic annotation; omission preserves the current lock",
                kind: ParamKind::Flag,
            },
            Param {
                required: false,
                name: "metadata",
                summary: "Replace component fields and attributes; omission preserves them",
                kind: ParamKind::PartMetadata,
            },
            Param {
                required: false,
                name: "simulation_source",
                summary: "Set independent simulation source parameters; null restores defaults",
                kind: ParamKind::SimulationSource,
            },
            Param {
                required: false,
                name: "field_layout",
                summary: "Replace this unit's field appearance; omission preserves it",
                kind: ParamKind::FieldLayouts,
            },
            Param {
                required: false,
                name: "rotation",
                summary: "Counterclockwise degrees; omission preserves orientation",
                kind: ParamKind::Rotation,
            },
            Param {
                required: false,
                name: "dry_run",
                summary: "Validate without editing; return complete proposed native documents with provisional allocation identities",
                kind: ParamKind::Flag,
            },
            Param { required: false, ..SYMBOL_X },
            Param { required: false, ..SYMBOL_Y },
            EXPECTED_REVISION,
            AUTO_HEAL,
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
        ],
    },
    Command {
        id: PLACE_FOOTPRINT,
        title: "Place Footprint",
        summary: "Place a built-in footprint for a schematic component with validated terminal-to-pad mapping. Refused if its pads would join two nets. Courtyard overlaps with neighbours are reported as warnings. Undoable.",
        params: &[
            BOARD,
            Param { required: true, name: "symbol", summary: "Placed symbol ID from project inspection", kind: ParamKind::SymbolId },
            Param { required: true, name: "definition", summary: "Pinned built-in footprint definition", kind: ParamKind::FootprintDefinition },
            Param { required: false, name: "pin_1_pad", summary: "Two-pin shorthand; mutually exclusive with mapping", kind: ParamKind::PadNumber },
            Param {
                required: false,
                name: "mapping",
                summary: "Explicit terminal-to-pad bijection; required for other terminal sets",
                kind: ParamKind::FootprintMapping,
            },
            Param { required: true, name: "x_nm", summary: "Footprint center X in nanometers", kind: ParamKind::Coordinate },
            Param { required: true, name: "y_nm", summary: "Footprint center Y in nanometers", kind: ParamKind::Coordinate },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: ASSIGN_FOOTPRINT,
        title: "Assign Footprint",
        summary: "Pin an exact package and terminal mapping, even before a board exists. No physical placement is created. Changing a placed package requires a reviewed update.",
        params: &[
            Param {
                required: false,
                name: "board",
                summary: "Existing board UUID; omit for schematic-only package choices",
                kind: ParamKind::BoardId,
            },
            Param { required: true, name: "component", summary: "Stable component ID from project inspection", kind: ParamKind::Text },
            Param { required: true, name: "library", summary: "Exact footprint library identity", kind: ParamKind::Text },
            Param { required: true, name: "definition", summary: "Exact physical footprint identity", kind: ParamKind::Text },
            Param { required: true, name: "definition_revision", summary: "Pinned content revision", kind: ParamKind::Revision },
            Param {
                required: true,
                name: "mapping",
                summary: "Explicit bijection from logical terminals to pad numbers",
                kind: ParamKind::FootprintMapping,
            },
            Param { name: "unconnected_pads", required: false, summary: "Explicit non-electrical pad IDs", kind: ParamKind::UnconnectedPads },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PLACE_ASSIGNED_FOOTPRINT,
        title: "Place Assigned Footprint",
        summary: "Place an assigned component using only its project-pinned package and mapping, optionally in its final orientation and side. Refused if its pads would join two nets, the same rule as moving or rotating it. Courtyard overlaps with neighbours are reported as warnings. Undoable.",
        params: &[
            BOARD,
            Param { required: true, name: "component", summary: "Assigned component ID", kind: ParamKind::Text },
            Param { required: true, name: "x_nm", summary: "Footprint origin X in nanometers", kind: ParamKind::Coordinate },
            Param { required: true, name: "y_nm", summary: "Footprint origin Y in nanometers", kind: ParamKind::Coordinate },
            Param {
                required: false,
                name: "rotation",
                summary: "Counterclockwise whole degrees from 0 through 359 around the footprint center, default zero",
                kind: ParamKind::BoardRotation,
            },
            Param {
                required: false,
                name: "side",
                summary: "front or back; a back footprint is mirrored and uses the back copper and technical layers. Default front",
                kind: ParamKind::BoardSide,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PLACE_ASSIGNED_FOOTPRINTS,
        title: "Place Assigned Footprints",
        summary: "Place a group of accepted assigned packages in a spaced grid at the given anchor. One atomic undo step; existing placements stay fixed. Refused if the placed pads would join two nets. Courtyard overlaps of the placed footprints are reported as warnings.",
        params: &[
            BOARD,
            Param { required: true, name: "components", summary: "Unique assigned component IDs, in placement order", kind: ParamKind::PartIds },
            SYMBOL_X,
            SYMBOL_Y,
            Param {
                required: false,
                name: "rotation",
                summary: "Counterclockwise quarter-turn group rotation, default zero",
                kind: ParamKind::Rotation,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: INITIALIZE_UPDATE_BASELINE,
        title: "Initialize Reviewed Board Updates",
        summary: "Adopt current assigned packages and connectivity as an accepted board baseline. Later schematic removals and exclusions retain their physical footprints until a reviewed update is applied.",
        params: &[BOARD, EXPECTED_REVISION],
    },
    board::relations::commands::ADD_COMMAND,
    board::relations::commands::EDIT_COMMAND,
    board::relations::commands::DELETE_COMMAND,
    board::relations::commands::PREVIEW_COMMAND,
    board::relations::commands::APPLY_COMMAND,
    board::relations::commands::CANCEL_COMMAND,
    board::relations::commands::LIST_COMMAND,
    board::relations::commands::FEATURES_COMMAND,
    board::relations::commands::FOLLOW_COMMAND,
    Command {
        id: PREVIEW_UPDATE,
        title: "Preview Board Update",
        summary: "Freeze a complete schematic-to-board change list and issue a session-local Apply token without changing the design or history.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                required: false,
                name: "relink_by_designator",
                summary: "Offer recovery of missing correspondence using exact, unique designators and compatible packages; default false",
                kind: ParamKind::Flag,
            },
            board::relations::commands::REMAP_CHOICES,
            Param {
                required: false,
                name: "exclude_changes",
                summary: "Preview-local change IDs to defer. Supplying the list, even [], consents to applying only the unblocked changes of a blocked preview; relation details then cover that subset",
                kind: ParamKind::BoardUpdateChangeIds,
            },
        ],
    },
    Command {
        id: PREVIEW_REFERENCE_RENUMBER,
        title: "Preview Board Renumbering",
        summary: "Preview renumbering by board position. Review the changes and pass the returned token to Apply at this revision.",
        params: &[Param { required: true, name: "board", summary: "UUID of the physical board", kind: ParamKind::BoardId }, EXPECTED_REVISION],
    },
    Command {
        id: APPLY_REFERENCE_RENAME,
        title: "Apply Board Renumbering",
        summary: "Apply reviewed board renumbering. Rename shared parts in one undo step without moving board objects.",
        params: &[
            Param { required: true, name: "board", summary: "UUID of the physical board", kind: ParamKind::BoardId },
            Param { required: true, name: "token", summary: "Exact proposal from pcb.preview_reference_renumber", kind: ParamKind::Text },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PREVIEW_REFERENCE_RENAME,
        title: "Preview Board Reference Rename",
        summary: "Preview a schematic reference rename for a placed footprint. Addresses the part by placed footprint identity and does not edit the project. Printed text is not a part reference.",
        params: &[
            Param { required: true, name: "board", summary: "UUID of the physical board from project inspection", kind: ParamKind::BoardId },
            Param { required: true, name: "footprint", summary: "Placed footprint ID from the addressed board", kind: ParamKind::FootprintId },
            Param { required: true, name: "reference", summary: "Proposed shared reference, such as R50", kind: ParamKind::Text },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SET_REMOVAL_LIMIT,
        title: "Set Board Removal Limit",
        summary: "Set the board's removal limit for Update PCB. Confirm only when selected removals exceed this count. Set 10 to restore the default.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { required: true, name: "limit", summary: "Maximum unconfirmed removals", kind: ParamKind::RemovalLimit },
        ],
    },
    Command {
        id: APPLY_UPDATE,
        title: "Apply Board Update",
        summary: "Accept one current preview atomically, preserving unchanged footprint placement and optionally excluding named changes. A blocked preview is refused unless Preview or Apply supplied exclude_changes. The reply's board_update_result says whether the board is complete and how many changes remain. Stale, replaced or foreign-session tokens are refused.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            UPDATE_PLAN_TOKEN,
            board::relations::commands::ACCEPT_LOSS,
            board::relations::commands::CONFIRM_REMAPS,
            Param {
                required: false,
                name: "confirm_removals",
                summary: "Confirm removals above the board limit; does not override locks",
                kind: ParamKind::Flag,
            },
            Param {
                required: false,
                name: "exclude_changes",
                summary: "Preview-local change IDs to defer, added to the preview's own exclusions. Supplying the list, even [], consents to applying only the unblocked changes; omitted on both calls, a blocked preview is refused",
                kind: ParamKind::BoardUpdateChangeIds,
            },
        ],
    },
    library::sources::FOOTPRINT_REVISION_COMMAND,
    library::sources::FOOTPRINT_REVISIONS_COMMAND,
    Command {
        id: CANCEL_UPDATE,
        title: "Cancel Board Update Preview",
        summary: "Revoke the named runtime preview without changing design state or history.",
        params: &[UPDATE_PLAN_TOKEN],
    },
    Command {
        id: board::padstack::SET_PAD_PROPERTIES,
        title: "Set Pad Properties",
        summary: "Set or reset one board-local pad's properties in one undoable edit.",
        params: &[
            BOARD,
            Param { required: true, name: "footprint", summary: "Placed footprint ID", kind: ParamKind::FootprintId },
            Param { required: true, name: "pad", summary: "Physical pad number", kind: ParamKind::PhysicalPadId },
            Param { required: true, name: "properties", summary: board::padstack::PROPERTIES_SUMMARY, kind: ParamKind::PlacedPadProperties },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SET_FOOTPRINT_TRANSFORM,
        title: "Move, Rotate or Flip Footprint",
        summary: "Set one footprint's center, counterclockwise orientation and optionally its board side, keeping its pad mapping. Track ends on its pads follow them unless drag_tracks is false; refused if the moved pads or tracks would join two nets. Courtyard overlaps with neighbours are reported as warnings, not refused. One undoable edit; unchanged values are a no-op.",
        params: &[
            BOARD,
            Param { required: true, name: "footprint", summary: "Placed footprint ID from board inspection", kind: ParamKind::FootprintId },
            Param { required: true, name: "x_nm", summary: "Footprint center X in nanometers", kind: ParamKind::Coordinate },
            Param { required: true, name: "y_nm", summary: "Footprint center Y in nanometers", kind: ParamKind::Coordinate },
            Param {
                required: true,
                name: "rotation",
                summary: "Counterclockwise whole degrees from 0 through 359 around the footprint center",
                kind: ParamKind::BoardRotation,
            },
            Param {
                required: false,
                name: "side",
                summary: "front or back; a back footprint is mirrored and uses the back copper and technical layers. Omitted keeps the side",
                kind: ParamKind::BoardSide,
            },
            Param {
                required: false,
                name: "drag_tracks",
                summary: "false leaves attached tracks where they are and lists the ends that lose their pad in detached_tracks. Defaults to true",
                kind: ParamKind::Flag,
            },
            MOVE_DRY_RUN,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PLACE_NEAR_PAD,
        title: "Place Footprint Near Pad",
        summary: "Move one footprint next to a pad of another footprint. Its courtyard sits gap_nm beyond the anchor footprint's courtyard in the chosen direction, with its pad in the anchor pad's net membership (or its origin) level with that pad. auto tries every direction, nearest first. Refused, naming each direction's reason, when the spot overlaps another courtyard, enters a footprint rule area or leaves the board. Track ends on its pads follow them. One undoable edit.",
        params: &[
            BOARD,
            Param { required: true, name: "footprint", summary: "Placed footprint ID to move", kind: ParamKind::FootprintId },
            Param {
                required: true,
                name: "anchor_footprint",
                summary: "Placed footprint ID that owns the anchor pad; it does not move",
                kind: ParamKind::FootprintId,
            },
            Param { required: true, name: "anchor_pad", summary: "Physical pad number on the anchor footprint", kind: ParamKind::PhysicalPadId },
            Param {
                required: false,
                name: "direction",
                summary: "left, right, above or below the anchor footprint as seen from the top with Y down, or auto (default) for the nearest free one",
                kind: ParamKind::PlacementDirection,
            },
            Param {
                required: false,
                name: "gap_nm",
                summary: "Courtyard-to-courtyard gap in nanometers, default 0 (touching)",
                kind: ParamKind::RuleLength,
            },
            Param {
                required: false,
                name: "rotation",
                summary: "Counterclockwise whole degrees from 0 through 359 for the moved footprint; omitted keeps its rotation",
                kind: ParamKind::BoardRotation,
            },
            Param {
                required: false,
                name: "side",
                summary: "front or back for the moved footprint; omitted keeps its side",
                kind: ParamKind::BoardSide,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SET_FOOTPRINT_REFERENCE_OFFSET,
        title: "Move Footprint Reference",
        summary: "Set a placed footprint's reference displacement from its library default, in footprint-local nanometers. Zero restores the library default.",
        params: &[
            BOARD,
            Param { required: true, name: "footprint", summary: "Placed footprint ID from board inspection", kind: ParamKind::FootprintId },
            Param {
                required: true,
                name: "offset",
                summary: "Local reference displacement in nanometers, at most 100 mm per axis",
                kind: ParamKind::Point,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: TIDY_FOOTPRINT_REFERENCES,
        title: "Tidy Reference Text",
        summary: "Tidy footprint reference text. Moves each addressed reference that covers a pad, a via open in the solder mask, another reference or the board edge to the first clear side of the footprint body seen on the board: above, below, left, then right, at the automatic reference gap. Clear references, hidden ones and, unless include_moved is true, ones with a saved offset stay put; a reference with no clear side stays put. Footprints are handled in ID order. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                required: true,
                name: "footprints",
                summary: "Unique placed footprint IDs from board inspection; none may be locked",
                kind: ParamKind::FootprintIds,
            },
            Param {
                required: false,
                name: "include_moved",
                summary: "Also re-place references that already have a saved offset. Defaults to false",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: SET_FOOTPRINT_REFERENCE_TEXT,
        title: "Edit Footprint Silkscreen Reference",
        summary: "Set local printed words, font, size, rotation, alignment and visibility. The component reference and schematic remain independently identified. Null appearance resets inheritance.",
        params: &[
            BOARD,
            Param { required: true, name: "footprint", summary: "Placed footprint ID from board inspection", kind: ParamKind::FootprintId },
            Param { required: true, name: "appearance", summary: "Sparse local print overrides, or null to reset", kind: ParamKind::ReferenceText },
            Param {
                required: false,
                name: "offset",
                summary: "Additional local displacement in nanometers; omission preserves its position",
                kind: ParamKind::Point,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SET_FOOTPRINT_REFERENCE_SETTINGS,
        title: "Edit Reference Text of Several Footprints",
        summary: "Change or reset shared reference text settings on every addressed footprint: visibility, font, text height, stroke width, rotation and alignment. Only the settings named in set or reset change; give at least one, and never the same setting in both. Each footprint keeps its other settings, its reference position and its custom printed text. If any footprint cannot take the result, nothing changes and the refusal names each one. One undo step.",
        params: &[
            BOARD,
            Param { required: true, name: "footprints", summary: "Unique placed footprint IDs from board inspection", kind: ParamKind::FootprintIds },
            Param {
                required: false,
                name: "set",
                summary: "Settings to set on every footprint. A height or stroke width given alone keeps each footprint's other size value",
                kind: ParamKind::ReferenceSettings,
            },
            Param {
                required: false,
                name: "reset",
                summary: "Settings to return to the board or library value; size resets height and stroke width together",
                kind: ParamKind::ReferenceResets,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: DELETE_FOOTPRINTS,
        title: "Delete Footprints",
        summary: "Remove selected board placements in one undo step. Retain schematic components and pinned physical package assignments.",
        params: &[
            BOARD,
            Param { required: true, name: "footprints", summary: "Unique placed footprint IDs from board inspection", kind: ParamKind::FootprintIds },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: MOVE_ITEMS,
        title: "Move Selected Items",
        summary: "Translate symbols, named-net anchors, wire routes, buses, bus entries, hierarchical labels and sheet symbols with their pins together; selected sheet pins slide to the nearest grid point on their sheet outline. Retain connections by default; disconnect cuts contacts outside the selection and leaves unselected routes fixed. Nets the move splits, joins or renames are reported. One undoable edit.",
        params: &[
            TRANSFORMED_ITEMS,
            Param { required: true, name: "dx_nm", summary: "Horizontal displacement in nanometers", kind: ParamKind::Displacement },
            Param { required: true, name: "dy_nm", summary: "Vertical displacement in nanometers", kind: ParamKind::Displacement },
            Param {
                required: false,
                name: "disconnect",
                summary: "Disconnect from unselected objects before translating, preserving connections within the selection",
                kind: ParamKind::Disconnect,
            },
            EXPECTED_REVISION,
            AUTO_HEAL,
            CONNECT_TOUCHING_PINS,
            JOIN_NETS,
            SCHEMATIC_MOVE_DRY_RUN,
        ],
    },
    Command {
        id: MIRROR_ITEMS,
        title: "Mirror Selected Items",
        summary: "Mirror the selection across a horizontal or vertical axis. Reflects symbols, named-net anchors, wire routes, buses, bus entries and hierarchical labels with their facing about the selection center and snaps the axis so grid points stay on the grid; selected sheet pins land on the nearest grid point of their sheet outline. Sheet symbols are refused. Symbols compose the reflection with their rotation; attached wires follow their pins. Nets the mirror splits, joins or renames are reported. One undoable edit.",
        params: &[TRANSFORMED_ITEMS, MIRROR_AXIS, EXPECTED_REVISION, CONNECT_TOUCHING_PINS, JOIN_NETS, SCHEMATIC_MOVE_DRY_RUN],
    },
    Command {
        id: ROTATE_ITEMS,
        title: "Rotate Selected Items",
        summary: "Turn the selection a quarter turn counterclockwise, or clockwise with clockwise, about its center, snapped so grid points stay on the grid, as R and Shift+R turn one symbol. Turns symbols, named-net anchors, notes, drawings, wire routes, buses, bus entries and hierarchical labels with their facing; selected sheet pins land on the nearest grid point of their sheet outline. Sheet symbols are refused. Attached wires follow their pins. Nets the rotation splits, joins or renames are reported. One undoable edit.",
        params: &[TRANSFORMED_ITEMS, EXPECTED_REVISION, TURN_CLOCKWISE, CONNECT_TOUCHING_PINS, JOIN_NETS, SCHEMATIC_MOVE_DRY_RUN],
    },
    Command {
        id: schematic::replace_text::REPLACE_TEXT,
        title: "Find and Replace Text",
        summary: "Replace text in net labels, hierarchical labels and their sheet pins, text notes, part values and component fields, on every sheet or a chosen one. The reply lists each change with its sheet, old and new text, and the nets that the new names join or split. dry_run gives the same list without editing. One text that cannot take its new content refuses the whole edit. One undoable edit.",
        params: &[
            Param { required: true, name: "find", summary: "Text to find", kind: ParamKind::FindText },
            Param {
                required: true,
                name: "replace",
                summary: "Text to put in its place; empty removes the found text",
                kind: ParamKind::ReplacementText,
            },
            Param {
                required: false,
                name: "kinds",
                summary: "Any of net_labels, hierarchical_labels, notes and fields; omitted searches all. A hierarchical label is also its sheet symbol's pin",
                kind: ParamKind::TextKinds,
            },
            Param { required: false, name: "match_case", summary: "Match upper and lower case exactly, the default", kind: ParamKind::Flag },
            Param { required: false, name: "whole", summary: "Match only texts that equal `find` from end to end", kind: ParamKind::Flag },
            Param { required: false, name: "sheet", summary: "Search only this sheet UUID; omitted searches every sheet", kind: ParamKind::SheetId },
            Param {
                required: false,
                name: "items",
                summary: "Change only these texts, each {id, field}, as listed by a dry run. A part without field stands for all its fields",
                kind: ParamKind::TextAddresses,
            },
            Param { required: false, name: "dry_run", summary: "List the changes without editing the project or history", kind: ParamKind::Flag },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: schematic::label_pins::LABEL_PINS,
        title: "Label Pins",
        summary: "Add a short wire and a label to several pins of one placed symbol, facing away from its body. Names are the pin names, or those given with the pins, between an optional prefix and suffix. Connected and no-connect pins, pins without a name and pins whose wire or label would touch something else are skipped and listed with the reason. Names that join several pins, or that an existing net already has, are listed. dry_run returns the same report without editing. One undo step.",
        params: &[
            SYMBOL,
            Param {
                required: false,
                name: "pins",
                summary: "Pins to label, each {pin, name}; name replaces the pin's own name. Omitted labels every pin of the symbol",
                kind: ParamKind::LabelPins,
            },
            Param {
                required: true,
                name: "style",
                summary: "local, global or hierarchical. A hierarchical label takes its direction from the pin type",
                kind: ParamKind::LabelPinStyle,
            },
            Param { required: false, name: "prefix", summary: "Text before every name", kind: ParamKind::Text },
            Param { required: false, name: "suffix", summary: "Text after every name", kind: ParamKind::Text },
            Param {
                required: false,
                name: "length_nm",
                summary: "Wire length between pin and label, default 2540000. 0 puts the label on the pin, except for hierarchical labels",
                kind: ParamKind::LabelPinLength,
            },
            Param { required: false, name: "dry_run", summary: "Report the labels without editing the project or history", kind: ParamKind::Flag },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: schematic::place_fields::PLACE_FIELDS,
        title: "Place Symbol Fields",
        summary: "Move reference and value text that covers a symbol body, pin, wire, label, note or other field to the first clear spot around its own symbol. Clear text, hidden fields and, unless include_moved is true, text with a saved offset stay put. Symbols are handled in ID order. Returns the moved fields and the ones with no clear spot, with what they cover; dry_run returns the same report without editing. One undo step.",
        params: &[
            Param {
                required: false,
                name: "symbols",
                summary: "Unique symbol IDs on the addressed sheet; omitted checks every symbol on it",
                kind: ParamKind::SymbolIds,
            },
            Param {
                required: false,
                name: "include_moved",
                summary: "Also move text that already has a saved offset. Defaults to false",
                kind: ParamKind::Flag,
            },
            Param {
                required: false,
                name: "dry_run",
                summary: "Plan and report the placement without editing the project or history",
                kind: ParamKind::Flag,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: schematic::align::ALIGN_SYMBOLS,
        title: "Align Symbols",
        summary: "Line symbol origins up on one grid coordinate, moving each symbol only along the given axis. Attached wiring stays orthogonal and connected: ground stubs and labels hanging off a pin move with it, a straight pin wire to a T-junction slides the junction along its rail, and other wires stretch. A move that joins, splits or renames a net is refused unless allow_connectivity_change is true. One undo step.",
        params: &[
            ARRANGED_SYMBOLS,
            ARRANGE_AXIS,
            Param {
                required: false,
                name: "anchor",
                summary: "first or last listed symbol, min or max coordinate, or center (the grid line nearest the middle); default first. Omit when giving at_nm.",
                kind: ParamKind::SymbolAlignAnchor,
            },
            Param {
                required: false,
                name: "at_nm",
                summary: "Explicit target coordinate on the arrangement grid (grid_nm), instead of an anchor",
                kind: ParamKind::Coordinate,
            },
            ARRANGE_GRID,
            EXPECTED_REVISION,
            AUTO_HEAL,
            ARRANGE_DRY_RUN,
            ALLOW_CONNECTIVITY_CHANGE,
        ],
    },
    Command {
        id: schematic::align::DISTRIBUTE_SYMBOLS,
        title: "Distribute Symbols",
        summary: "Space symbol origins along one axis on the schematic grid, keeping their order. Give pitch_nm for a fixed spacing or span_nm for the first-to-last distance; omit both to spread them evenly over their current extent. Attached wiring follows as for schematic.align_symbols, and a move that changes connectivity is refused unless allow_connectivity_change is true. One undo step.",
        params: &[
            Param {
                required: true,
                name: "symbols",
                summary: "Two or more unique symbol IDs on the addressed sheet; ties in position keep this order",
                kind: ParamKind::SymbolIds,
            },
            ARRANGE_AXIS,
            Param {
                required: false,
                name: "pitch_nm",
                summary: "Spacing between neighbouring symbol origins, a positive multiple of the arrangement grid (grid_nm, default 1.27 mm)",
                kind: ParamKind::SymbolPitch,
            },
            Param {
                required: false,
                name: "span_nm",
                summary: "Distance from the first to the last symbol origin; positions round to the grid. Omit both pitch_nm and span_nm to keep the current extent.",
                kind: ParamKind::SymbolSpan,
            },
            Param {
                required: false,
                name: "anchor",
                summary: "Which end stays in place: min (default) keeps the symbol with the smallest coordinate, max the largest, center the grid line nearest the middle",
                kind: ParamKind::SymbolDistributeAnchor,
            },
            ARRANGE_GRID,
            EXPECTED_REVISION,
            AUTO_HEAL,
            ARRANGE_DRY_RUN,
            ALLOW_CONNECTIVITY_CHANGE,
        ],
    },
    Command {
        id: DELETE_ITEMS,
        title: "Delete Selected Items",
        summary: "Remove selected no-connect markers (keeping their owners), or symbols, named-net anchors, buses, bus entries, sheet symbols (their child sheets stay as root sheets), hierarchical labels (with their parent sheet pins), selected and incident wires and unused components. With keep_wires, wires attached to deleted symbols stay as free-ended routes unless selected. With an accepted baseline, retain their footprints pending review; otherwise remove them. One undoable edit.",
        params: &[ITEMS, EXPECTED_REVISION, KEEP_WIRES],
    },
    Command {
        id: INITIALIZE_BOARD_SETUP,
        title: "Initialize Board Setup",
        summary: "Create stable layers and a rigid stackup. Existing placements require explicit binding resolution; thickness and materials remain unspecified. Undoable.",
        params: &[
            BOARD,
            Param { required: true, name: "copper_layers", summary: "Even copper-layer count from 2 through 64", kind: ParamKind::CopperLayers },
            Param {
                required: false,
                name: "resolve_existing_footprints",
                summary: "Explicitly resolve existing component-side pads to front copper and all-copper pads across the stack; retain marker-only pads",
                kind: ParamKind::ResolveExistingFootprints,
            },
            Param {
                required: false,
                name: "silkscreen",
                summary: "Board print settings to apply atomically with setup",
                kind: ParamKind::SilkscreenSettings,
            },
            Param {
                required: false,
                name: "setup",
                summary: "Complete staged setup; its copper count must match copper_layers and occupied drawings must retain valid layers",
                kind: ParamKind::BoardSetup,
            },
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SET_BOARD_SETUP,
        title: "Set Board Setup (Layer Stack)",
        summary: "Validate and replace layers and physical stackup in one undo step. Populated topology changes require explicit compatible-binding consent.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "setup",
                summary: "Complete setup from inspection; lengths are exact integer nanometers",
                kind: ParamKind::BoardSetup,
            },
            Param {
                required: false,
                name: "resolve_existing_footprints",
                summary: "Explicitly adopt changed front/all-copper spans while retaining surviving layer roles and identities",
                kind: ParamKind::ResolveExistingFootprints,
            },
            Param {
                required: false,
                name: "silkscreen",
                summary: "Board print settings to apply atomically with setup",
                kind: ParamKind::SilkscreenSettings,
            },
            Param {
                required: false,
                name: "plan_token",
                summary: "Current session's setup preview token; candidate and consent must match",
                kind: ParamKind::Text,
            },
            EXPECTED_REVISION,
            REFERENCE_INTENT,
            REVIEW_REFERENCE_BINDINGS,
        ],
    },
    board::stack_exchange::COMMANDS[0],
    board::stack_exchange::COMMANDS[1],
    Command {
        id: INSPECT_LAYER_GROUPS,
        title: "Inspect Layer Groups",
        summary: "Read computed physical/role groups and authored named groups in physical order.",
        params: &[BOARD],
    },
    Command {
        id: board::impedance::CALCULATE_IMPEDANCE,
        title: "Calculate Track Impedance",
        summary: "Evaluate stackup impedance inputs without editing. Resolves a typed cross_section once (or takes one back) and \
evaluates one width or gap trial; returns one status, the method block, the cover used and its sources.",
        params: &[
            BOARD,
            Param {
                name: "signal_layer",
                required: false,
                summary: "Signal copper layer UUID from board setup; required unless cross_section is given",
                kind: ParamKind::ImpedanceSignalLayer,
            },
            Param {
                name: "reference_layers",
                required: false,
                summary: "Required unless cross_section is given: one reference UUID for microstrip or two for stripline, all distinct from signal_layer",
                kind: ParamKind::ImpedanceReferenceLayers,
            },
            Param {
                name: "topology",
                required: false,
                summary: "Transmission-line topology identifier; required unless cross_section is given",
                kind: ParamKind::ImpedanceTopology,
            },
            Param { name: "mode", required: true, summary: "forward, inverse_width or inverse_gap", kind: ParamKind::ImpedanceMode },
            Param { name: "width_nm", required: false, summary: "Positive trace width in integer nanometers", kind: ParamKind::ImpedanceLength },
            Param {
                name: "gap_nm",
                required: false,
                summary: "Positive differential spacing in integer nanometers",
                kind: ParamKind::ImpedanceLength,
            },
            Param {
                name: "target_z0_milliohm",
                required: false,
                summary: "Positive single-ended impedance target in milliohms",
                kind: ParamKind::ImpedanceTargetMilliohm,
            },
            Param {
                name: "target_zdiff_milliohm",
                required: false,
                summary: "Positive differential impedance target in milliohms",
                kind: ParamKind::ImpedanceTargetMilliohm,
            },
            Param {
                name: "selector",
                required: false,
                summary: "Select a dielectric report for stackup Dk; omit when reusing cross_section",
                kind: ParamKind::ImpedanceSelector,
            },
            Param {
                name: "model",
                required: false,
                summary: "Optional caller model preference; reported as requested_model without selecting a solver",
                kind: ParamKind::Text,
            },
            Param {
                name: "cross_section",
                required: false,
                summary: "Reuse a confirmed section for a new trial; symmetric_stripline requires equal front and back span heights",
                kind: ParamKind::ImpedanceCrossSection,
            },
            Param {
                name: "cover_height_nm",
                required: false,
                summary: "Cover height over a surface signal; replaces the stackup solder mask thickness",
                kind: ParamKind::ImpedanceCoverHeight,
            },
            Param {
                name: "cover_dk_millionths",
                required: false,
                summary: "Cover Dk over a surface signal in millionths; replaces the stackup solder mask Dk",
                kind: ParamKind::ImpedanceCoverDk,
            },
            Param {
                name: "uncoated",
                required: false,
                summary: "Declare a surface signal uncoated; excludes the cover values",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: PREVIEW_BOARD_SETUP,
        title: "Preview Board Setup",
        summary: "Review affected layers and objects, consent and Apply refusal without changing the project.",
        params: &[
            BOARD,
            Param { required: true, name: "setup", summary: "Complete candidate setup to review", kind: ParamKind::BoardSetup },
            Param {
                required: false,
                name: "resolve_existing_footprints",
                summary: "Explicitly consent to compatible front/all-copper span changes",
                kind: ParamKind::ResolveExistingFootprints,
            },
            Param { required: false, name: "silkscreen", summary: "Board print settings reviewed with setup", kind: ParamKind::SilkscreenSettings },
            EXPECTED_REVISION,
            REFERENCE_INTENT,
            REVIEW_REFERENCE_BINDINGS,
        ],
    },
    Command {
        id: CANCEL_BOARD_SETUP_PREVIEW,
        title: "Cancel Board Setup Preview",
        summary: "Revoke only the named setup preview without changing the project or history.",
        params: &[BOARD, Param { required: true, name: "plan_token", summary: "Current session's setup preview token", kind: ParamKind::Text }],
    },
    Command {
        id: SET_SILKSCREEN,
        title: "Set Silkscreen Settings",
        summary: "Set physical text height, stroke width and copper-pad clearance for this board. Undoable.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "settings",
                summary: "Physical silkscreen settings in integer nanometers",
                kind: ParamKind::SilkscreenSettings,
            },
            EXPECTED_REVISION,
        ],
    },
    library::sources::COMMANDS[0],
    library::sources::COMMANDS[1],
    library::sources::COMMANDS[2],
    library::sources::COMMANDS[3],
    library::sources::COMMANDS[4],
    library::sources::COMMANDS[5],
    library::sources::COMMANDS[6],
    library::sources::COMMANDS[7],
    library::sources::COMMANDS[8],
    library::sources::COMMANDS[9],
    library::sources::COMMANDS[10],
    library::sources::COMMANDS[11],
    library::sources::COMMANDS[12],
    library::sources::COMMANDS[13],
    library::sources::COMMANDS[14],
    library::sources::COMMANDS[15],
    library::sources::COMMANDS[16],
    library::sources::COMMANDS[17],
    library::sources::COMMANDS[18],
    library::sources::COMMANDS[19],
    library::sources::COMMANDS[20],
    library::sources::COMMANDS[21],
    library::sources::COMMANDS[22],
    library::sources::COMMANDS[23],
    library::sources::COMMANDS[24],
    library::sources::COMMANDS[25],
    library::sources::COMMANDS[26],
    library::sources::COMMANDS[27],
    library::sources::COMMANDS[28],
    library::sources::COMMANDS[29],
    library::sources::COMMANDS[30],
    library::sources::COMMANDS[31],
    library::sources::lifecycle::COMMANDS[0],
    library::sources::lifecycle::COMMANDS[1],
    library::sources::lifecycle::COMMANDS[2],
    review_comments::COMMANDS[0],
    review_comments::COMMANDS[1],
    review_comments::COMMANDS[2],
    review_comments::COMMANDS[3],
    review_comments::COMMANDS[4],
    part_instances::commands::COMMANDS[0],
    part_instances::commands::COMMANDS[1],
    part_instances::fields::COMMAND,
    part_instances::table::COMMAND,
    board::model_states::COMMAND,
    Command {
        id: board::zones::ADD_ZONE,
        title: "Add Zone",
        summary: "Add an authored copper-zone outline without fill on one copper layer (`layer`) or several (`layers`); derived net promotion shares one undo step. Returns the new zone ID as `zone_id`.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "layer", required: false, summary: "Copper layer UUID; give layer or layers", kind: ParamKind::DrawingId },
            Param {
                name: "layers",
                required: false,
                summary: "Copper layer UUIDs to fill the one outline on; give layer or layers",
                kind: ParamKind::ZoneLayers,
            },
            Param { name: "points", required: true, summary: "3–256 simple polygon vertices; closure is implicit", kind: ParamKind::ZonePoints },
            Param { name: "holes", required: false, summary: "Separate enclosed polygons to leave free of zone copper", kind: ParamKind::ZoneHoles },
            Param { name: "net", required: false, summary: "Registered net UUID; choose net or target", kind: ParamKind::DrawingId },
            Param { name: "target", required: false, summary: "Scoped persistent net or current derived anchor", kind: ParamKind::ClassTarget },
            Param { name: "options", required: false, summary: "Complete zone settings; omitted uses defaults", kind: ParamKind::ZoneOptions },
        ],
    },
    Command {
        id: board::zones::SET_ZONE,
        title: "Edit Zone",
        summary: "Edit one zone's authored outline, copper layers, net or complete settings. No fill is created.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zone", required: true, summary: "Zone UUID from inspection", kind: ParamKind::DrawingId },
            Param {
                name: "layer",
                required: false,
                summary: "Replace the zone's layers with this one copper layer UUID",
                kind: ParamKind::DrawingId,
            },
            Param {
                name: "layers",
                required: false,
                summary: "Replace the zone's layers with these copper layer UUIDs",
                kind: ParamKind::ZoneLayers,
            },
            Param { name: "points", required: false, summary: "Replacement simple polygon vertices", kind: ParamKind::ZonePoints },
            Param { name: "holes", required: false, summary: "Separate enclosed polygons to leave free of zone copper", kind: ParamKind::ZoneHoles },
            Param { name: "net", required: false, summary: "Registered net UUID", kind: ParamKind::DrawingId },
            Param { name: "target", required: false, summary: "Scoped persistent net or current derived anchor", kind: ParamKind::ClassTarget },
            Param { name: "options", required: false, summary: "Replace all zone settings; omitted retains settings", kind: ParamKind::ZoneOptions },
            Param {
                name: "outline_tie",
                required: false,
                summary: "Tie the zone to the Board Outline with {pullback_nm}, or pass null to break an existing tie; omitted retains the current tie",
                kind: ParamKind::OutlineTie,
            },
        ],
    },
    Command {
        id: board::zones::DELETE_ZONES,
        title: "Delete Zones",
        summary: "Remove distinct existing zone outlines in one undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zones", required: true, summary: "Nonempty list of existing zone UUIDs", kind: ParamKind::ZoneIds },
        ],
    },
    Command {
        id: board::zones::reshape::SPLIT_ZONE,
        title: "Split Zone",
        summary: "Divide one zone along a drawn line, or with `by_layer` into one zone for each of its copper layers. Every piece keeps the net and settings, and the largest piece, or the first layer, keeps the zone's ID. The reply's `zones` lists the changed and created IDs. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zone", required: true, summary: "Zone UUID from inspection", kind: ParamKind::DrawingId },
            Param {
                name: "line",
                required: false,
                summary: "2–64 points of the dividing line, from outside the zone or on its edge to outside or on its edge; give line or by_layer",
                kind: ParamKind::SplitLine,
            },
            Param {
                name: "by_layer",
                required: false,
                summary: "true makes one zone for each copper layer; give line or by_layer",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::zones::reshape::MERGE_ZONES,
        title: "Merge Zones",
        summary: "Join touching or overlapping zones on the same net and copper layers into one outline. Zones with different settings are refused with the names of those settings unless `keep` chooses one. The reply's `zones` lists the changed and removed IDs. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zones", required: true, summary: "Two or more zone UUIDs", kind: ParamKind::ZoneIds },
            Param {
                name: "keep",
                required: false,
                summary: "The merged zone whose ID and settings the result keeps; the first by default when the settings are equal",
                kind: ParamKind::DrawingId,
            },
        ],
    },
    Command {
        id: board::zones::reshape::SUBTRACT_FROM_ZONE,
        title: "Subtract from Zone",
        summary: "Remove a shape from a zone's outline. A shape inside the zone becomes a cutout; one that divides the zone leaves several zones with the same net and settings, and the largest keeps the ID. The reply's `zones` lists the changed and created IDs. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zone", required: true, summary: "Zone UUID from inspection", kind: ParamKind::DrawingId },
            Param {
                name: "points",
                required: true,
                summary: "3–256 vertices of the shape to remove; closure is implicit",
                kind: ParamKind::ZoneMask,
            },
        ],
    },
    Command {
        id: board::zones::reshape::COPY_ZONE,
        title: "Copy Zone to Layers",
        summary: "Add a zone with the same outline, net and settings on each of the given copper layers. The copies are separate zones; use pcb.set_zone with `layers` to keep one outline for several layers. The reply's `zones` lists the created IDs. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "zone", required: true, summary: "Zone UUID from inspection", kind: ParamKind::DrawingId },
            Param { name: "layers", required: true, summary: "Copper layer UUIDs that the zone is not on", kind: ParamKind::ZoneLayers },
        ],
    },
    Command {
        id: ADD_DRAWING,
        title: "Draw Board Graphic",
        summary: "Add a physical-width graphic on a non-copper layer. Copper linework uses pcb.add_tracks. Legacy Board Outline hairlines remain supported. Returns the new drawing ID as `drawing_id`.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "layer", required: true, summary: "Non-copper layer UUID from inspection", kind: ParamKind::DrawingId },
            Param { name: "points", required: true, summary: "Ordered vertices in integer nanometers", kind: ParamKind::DrawingPoints },
            Param {
                name: "stroke_nm",
                required: false,
                summary: "Physical stroke in nanometers; required outside Board Outline",
                kind: ParamKind::TrackWidth,
            },
            Param { name: "arcs", required: false, summary: "Optional circular-arc edges keyed by segment index", kind: ParamKind::DrawingArcs },
            Param { name: "closed", required: true, summary: "Join the last vertex to the first", kind: ParamKind::Closed },
            Param { name: "filled", required: false, summary: "Solid fill for a closed silkscreen polygon", kind: ParamKind::Closed },
            Param {
                name: "text",
                required: false,
                summary: "Silkscreen text metrics with a single anchor in points",
                kind: ParamKind::BoardDrawingText,
            },
            Param {
                name: "code",
                required: false,
                summary: "QR code text and settings, centred on a single point on silkscreen; it takes no stroke, fill or text",
                kind: ParamKind::BoardDrawingCode,
            },
        ],
    },
    Command {
        id: SET_DRAWING,
        title: "Edit Board Drawing",
        summary: "Replace one layer graphic's vertices without changing its identity or layer.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "drawing", required: true, summary: "Drawing UUID from inspection", kind: ParamKind::DrawingId },
            Param { name: "points", required: true, summary: "Replacement vertices in integer nanometers", kind: ParamKind::DrawingPoints },
            Param {
                name: "stroke_nm",
                required: false,
                summary: "Physical stroke in nanometers; omitted retains the current width",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "arcs",
                required: false,
                summary: "Optional circular-arc edges keyed by segment index; omitted leaves straight edges",
                kind: ParamKind::DrawingArcs,
            },
            Param { name: "closed", required: true, summary: "Join the last vertex to the first", kind: ParamKind::Closed },
            Param { name: "filled", required: false, summary: "Solid fill for a closed silkscreen polygon", kind: ParamKind::Closed },
            Param {
                name: "text",
                required: false,
                summary: "Silkscreen text metrics with a single anchor in points",
                kind: ParamKind::BoardDrawingText,
            },
            Param {
                name: "code",
                required: false,
                summary: "QR code text and settings, centred on a single point on silkscreen; it takes no stroke, fill or text",
                kind: ParamKind::BoardDrawingCode,
            },
        ],
    },
    Command {
        id: DELETE_DRAWING,
        title: "Delete Board Drawing",
        summary: "Remove one addressed graphic, retaining its layer. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "drawing", required: true, summary: "Drawing UUID from inspection", kind: ParamKind::DrawingId },
        ],
    },
    Command {
        id: SET_OUTLINE_FROM_DRAWINGS,
        title: "Set Board Outline from Selection",
        summary: "Set the board outline from selected drawings. Join selected non-copper graphics at exact endpoints into one outer outline with optional cut-outs. Keep true arcs and the source graphics. Invalid topology is refused, with gap ends or branch points named. One undo step; dry_run validates and reports the loops without changes.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "drawings",
                required: true,
                summary: "Unique drawing UUIDs on non-copper layers other than Board Outline",
                kind: ParamKind::DrawingIds,
            },
            Param {
                name: "layer",
                required: false,
                summary: "Board Outline layer UUID; defaults to the existing closed outline's layer, required if closed contours span layers",
                kind: ParamKind::OutlineLayerId,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Report the loops and replaced graphics without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: EDIT_OUTLINE_CORNERS,
        title: "Edit Outline Corners",
        summary: "Chamfer or round selected or all straight corners on a closed drawing in one undo step. Round uses tangent arcs on Board Outline. dry_run previews points and arcs.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "drawing", required: true, summary: "Drawing UUID of a closed outline chain from inspection", kind: ParamKind::DrawingId },
            Param {
                name: "style",
                required: true,
                summary: "Corner treatment style (chamfer, round or fillet)",
                kind: ParamKind::OutlineCornerStyle,
            },
            Param {
                name: "size_nm",
                required: true,
                summary: "Positive chamfer distance or round radius in nanometers",
                kind: ParamKind::OutlineCornerSize,
            },
            Param {
                name: "corners",
                required: false,
                summary: "0-based corner vertex indices to edit; omit for every corner between two straight edges",
                kind: ParamKind::OutlineCorners,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and return the preview without changing the project or undo history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::artwork_import::IMPORT_ARTWORK,
        title: "Import Artwork",
        summary: "Import SVG or DXF vector artwork onto a non-copper layer as board drawings, or closed contours as the Board Outline, in one undo step. Curves become straight pieces within tolerance_nm. Refuses, with locations, elements it can't represent (unless skip_unsupported), open or crossing outline contours and results beyond the board drawing limits. dry_run previews the placed geometry without changing the project; an applied import returns drawing_ids.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "format", required: true, summary: "svg or dxf", kind: ParamKind::Artwork(board::artwork_import::Parameter::Format) },
            Param {
                name: "text",
                required: true,
                summary: "The file's UTF-8 text, at most 4 MiB",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Text),
            },
            Param {
                name: "layer",
                required: true,
                summary: "Non-copper layer UUID from inspection; a Board Outline layer imports closed contours as the outline",
                kind: ParamKind::DrawingId,
            },
            Param {
                name: "units",
                required: false,
                summary: "What one file unit measures; omitted uses the DXF $INSUNITS or the SVG width and viewBox, else millimetres (DXF) or CSS pixels (SVG)",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Units),
            },
            Param {
                name: "scale",
                required: false,
                summary: "Scale factor applied after units, default 1",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Scale),
            },
            Param {
                name: "anchor",
                required: false,
                summary: "Point of the placed artwork put on origin: file_origin (default), center or a bounding-box corner",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Anchor),
            },
            Param {
                name: "origin",
                required: false,
                summary: "Board point for the anchor in integer nanometers, default (0, 0)",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Origin),
            },
            Param {
                name: "mirror",
                required: false,
                summary: "Mirror left to right about the anchor, as for the bottom side",
                kind: ParamKind::Flag,
            },
            Param {
                name: "fill",
                required: false,
                summary: "outline (default) strokes every contour; solid fills closed contours by their fill rule, keeping holes (silkscreen only)",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Fill),
            },
            Param {
                name: "stroke_nm",
                required: false,
                summary: "Line width in nanometers; required except on Board Outline",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "tolerance_nm",
                required: false,
                summary: "Largest distance between a curve and its straight pieces, default 10000",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::Tolerance),
            },
            Param {
                name: "source_layers",
                required: false,
                summary: "Import only these DXF layers or SVG layer groups (by label or ID); omitted imports every layer",
                kind: ParamKind::Artwork(board::artwork_import::Parameter::SourceLayers),
            },
            Param {
                name: "replace_outline",
                required: false,
                summary: "Remove the layer's existing drawings in the same step (Board Outline layers only)",
                kind: ParamKind::Flag,
            },
            Param {
                name: "skip_unsupported",
                required: false,
                summary: "Import the rest when the file has elements the import can't represent; the reply lists them",
                kind: ParamKind::Flag,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and return the preview without changing the project or undo history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: SET_OUTLINE_DIMENSION,
        title: "Set Outline Dimension",
        summary: "Set one dimension of a closed outline drawing by moving its vertices: an edge length (the free vertex moves along the edge), the width or height (vertices past the midline on the free side move together), or one corner position. With arc edges only the width and height can be set: straight edges along that axis change length and every radius stays. Keeps the vertex count and order. Refuses a result that collapses an edge, crosses itself or conflicts with another board outline or cut-out. One undo step; dry_run previews without changing history.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "drawing", required: true, summary: "Drawing UUID of a closed outline chain from inspection", kind: ParamKind::DrawingId },
            Param {
                name: "dimension",
                required: true,
                summary: "edge_length (needs edge, value_nm), width or height (need value_nm), or corner (needs vertex, x_nm, y_nm)",
                kind: ParamKind::OutlineDimension,
            },
            Param {
                name: "value_nm",
                required: false,
                summary: "Target length in integer nanometers for edge_length, width or height",
                kind: ParamKind::OutlineDimensionLength,
            },
            Param {
                name: "anchor",
                required: false,
                summary: "Which end stays fixed: start (default; the edge's first vertex, or the smaller-coordinate side) or end",
                kind: ParamKind::OutlineDimensionAnchor,
            },
            Param {
                name: "edge",
                required: false,
                summary: "0-based edge index for edge_length; edge i runs from vertex i to the next vertex",
                kind: ParamKind::OutlineVertexIndex,
            },
            Param { name: "vertex", required: false, summary: "0-based corner index for corner", kind: ParamKind::OutlineVertexIndex },
            Param { name: "x_nm", required: false, summary: "New corner X in nanometers for corner", kind: ParamKind::Coordinate },
            Param { name: "y_nm", required: false, summary: "New corner Y in nanometers for corner", kind: ParamKind::Coordinate },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and return the preview without changing the project or undo history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::circular_guide::INSPECT_GUIDES,
        title: "Inspect Circular Routing Guides",
        summary: "List exact circular holes and footprint graphics with revision-local addressed subpaths. No fitted polygons or authored changes.",
        params: &[Param { required: true, ..BOARD }],
    },
    Command {
        id: board::circular_guide::ROUTE_GUIDE,
        title: "Route Along Circular Guide",
        summary: "Connect two points by tangent lines and a concentric native arc at an explicit copper-edge clearance. Resolves the addressed guide against expected_revision and validates all copper in one Undo step. Physical holes allow outside routing only. Graphic clearance is measured from its nominal centerline. Complete circular board drawings are also supported.",
        params: &[
            Param { required: true, ..BOARD },
            Param { required: true, ..EXPECTED_REVISION },
            Param {
                name: "guide",
                required: true,
                summary: "Address from pcb.circular_guides on the captured revision",
                kind: ParamKind::CircularGuide,
            },
            Param {
                name: "prefix",
                required: false,
                summary: "Unpublished ordinary route ending at from, validated and placed atomically with the arc",
                kind: ParamKind::CircularRoutePrefix,
            },
            Param { name: "layer", required: true, summary: "Copper layer UUID", kind: ParamKind::DrawingId },
            Param { name: "from", required: true, summary: "Route pickup; tangent entry is computed", kind: ParamKind::Point },
            Param { name: "to", required: true, summary: "Route destination; tangent exit is computed", kind: ParamKind::Point },
            Param {
                name: "clearance_nm",
                required: true,
                summary: "Guide circumference to copper-edge distance in nanometres",
                kind: ParamKind::RuleLength,
            },
            Param { name: "width_nm", required: true, summary: "Copper width in nanometres", kind: ParamKind::TrackWidth },
            Param {
                name: "inside",
                required: false,
                summary: "Route inside a graphic circle; default outside; invalid for physical holes",
                kind: ParamKind::Flag,
            },
            Param {
                name: "clockwise",
                required: false,
                summary: "Optional fixed sweep in board coordinates; omit to choose the shorter feasible tangent construction",
                kind: ParamKind::Flag,
            },
            Param { name: "dry_run", required: false, summary: "Validate without publishing or history changes", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: board::radius_route::ROUTE_RADIUS,
        title: "Route Radius Arc",
        summary: "Add one true circular track from a start, outgoing tangent and endpoint direction at an explicit centerline radius. Checks copper and board-edge clearance and class width; one Undo step, dry_run publishes nothing. The endpoint is projected onto the radius, with native integer precision reported in the arc.",
        params: &[
            Param { required: true, ..BOARD },
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "layer", required: true, summary: "Copper layer UUID", kind: ParamKind::DrawingId },
            Param { name: "start", required: true, summary: "Exact arc start", kind: ParamKind::Point },
            Param { name: "tangent", required: true, summary: "Point defining the outgoing tangent from start", kind: ParamKind::Point },
            Param {
                name: "toward",
                required: true,
                summary: "Endpoint direction from the circle center; projected onto the radius",
                kind: ParamKind::Point,
            },
            Param {
                name: "radius_nm",
                required: true,
                summary: "Copper-centerline radius in nanometres; represented within 1 nm",
                kind: ParamKind::OutlineCornerSize,
            },
            Param { name: "width_nm", required: true, summary: "Copper width in nanometres", kind: ParamKind::TrackWidth },
            Param {
                name: "clockwise",
                required: false,
                summary: "Clockwise in board coordinates (X right, Y down); default true",
                kind: ParamKind::Flag,
            },
            Param { name: "dry_run", required: false, summary: "Check and report without changing the board or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: board::arc::SET_ARCS,
        title: "Store Circular Tracks",
        summary: "Replace circular copper records. Stores exact records without conductive validation. Connectivity, ratsnest, via inspection, clearance queries, DRC, zone refill, fabrication, arc transforms, item moves and board clipboard account for arcs. Other board edits also run beside arcs. Track merge, unroute, the voltage-drop context and teardrop edits refuse boards with arcs. One undo step; dry_run returns the full before/after lists without changes.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "arcs",
                required: true,
                summary: "Complete arc list with caller-owned stable UUIDs; empty removes all arcs",
                kind: ParamKind::ArcTracks,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and report the full diff without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::arc::TRANSFORM_ARCS,
        title: "Transform Circular Tracks",
        summary: "Transform addressed circular copper arcs. Translates, quarter-turn rotates, or mirrors in exact integer nanometres (optional mirror across anchor, then counterclockwise quarter-turn rotation about anchor, then translation). One undo step; dry_run returns the full before/after lists without changes.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            EXPECTED_REVISION,
            Param { name: "arcs", required: true, summary: "Nonempty list of existing circular arc UUIDs to transform", kind: ParamKind::ArcIds },
            Param {
                name: "anchor",
                required: false,
                summary: "Integer anchor point for rotation and mirroring (defaults to 0, 0)",
                kind: ParamKind::Point,
            },
            Param { name: "dx_nm", required: false, summary: "Horizontal translation in nanometres (defaults to 0)", kind: ParamKind::Displacement },
            Param { name: "dy_nm", required: false, summary: "Vertical translation in nanometres (defaults to 0)", kind: ParamKind::Displacement },
            NET_ROTATION,
            Param {
                name: "mirror",
                required: false,
                summary: "Optional horizontal or vertical reflection across anchor; reverses arc sweep direction",
                kind: ParamKind::MirrorAxis,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and report the full diff without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::round_corners::ROUND_CORNERS,
        title: "Round Track Corners",
        summary: "Replace each corner between two selected straight track segments with a tangent native arc of the given radius, in one undo step. Where the selection holds both conductors of a differential pair bending in parallel, they get concentric arcs (inner radius, outer radius plus the pitch) so the gap stays constant, and the report gives how each bend changes the pair's skew. Refused with the board unchanged, naming the corner, when the radius does not fit the adjacent segments, an arc would break copper or board-edge clearance the sharp corner kept, enter an area that forbids tracks or be too short for Gerber export, copper would lose a contact, or a pair corner has no parallel partner. Joints at vias, branches or width changes, and the pair corners matching them, are left alone and listed. dry_run changes nothing and lists no new arc IDs.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "tracks",
                required: true,
                summary: "Unique track segment UUIDs; every corner where exactly two of them meet is rounded",
                kind: ParamKind::TrackIds,
            },
            Param {
                name: "radius_nm",
                required: false,
                summary: "Arc centerline radius in integer nanometers (the inner radius of a pair bend); give this or radius_widths",
                kind: ParamKind::CornerRadius,
            },
            Param {
                name: "radius_widths",
                required: false,
                summary: "Arc centerline radius as a multiple of each corner's track width; give this or radius_nm",
                kind: ParamKind::CornerRadiusWidths,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and report the rounding without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::teardrop::EDIT_TEARDROPS,
        title: "Edit Straight Via Teardrops",
        summary: "Add and remove board-owned straight-via teardrops in one undo step. Blocked sites report the rule and obstacle; dry_run never changes history.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            Param { required: true, ..EXPECTED_REVISION },
            Param {
                name: "edits",
                required: true,
                summary: "Lists of authored records to add and intent UUIDs to remove",
                kind: ParamKind::TeardropEdits,
            },
            Param { name: "dry_run", required: false, summary: "Report the full diff without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: ADD_TRACKS,
        title: "Route Track",
        summary: "Add a path of straight copper segments, with a through via at each layer change, in one undo step. Refused if its copper would join two different nets or enter a footprint rule area that forbids tracks or vias on that layer. Returns the new track IDs in path order as `track_ids`, the layer-change via IDs as `via_ids`, the new extra legs of shoved tracks split by `replacements` as `replacement_track_ids`, and with `corner_radius_nm` the new arcs as `arc_ids`. Loop removal follows the realized route, including its rounded corners.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "layer", required: true, summary: "Copper layer UUID from board inspection", kind: ParamKind::DrawingId },
            Param {
                name: "width_nm",
                required: false,
                summary: "Track width in integer nanometers; omitted uses the board preference",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "points",
                required: true,
                summary: "Ordered path vertices in integer nanometers; each neighbor pair becomes one segment",
                kind: ParamKind::TrackPath,
            },
            Param {
                name: "corner_radius_nm",
                required: false,
                summary: "Round the route's corners: centerline radius of each arc in integer nanometers. A corner without room or clearance for it gets the largest radius that fits, or stays sharp, and is listed in `reduced_corners`; omitted keeps sharp corners",
                kind: ParamKind::CornerRadius,
            },
            Param {
                name: "segment_widths_nm",
                required: false,
                summary: "Exactly one width per consecutive point pair when present, overriding the uniform width",
                kind: ParamKind::TrackSegmentWidths,
            },
            Param {
                name: "merge_same_net",
                required: false,
                summary: "Allow displaced tracks to merge with their original net or copper island; defaults to preserving spacing",
                kind: ParamKind::Flag,
            },
            Param {
                name: "via_moves",
                required: false,
                summary: "Through via UUIDs and new centers; submit the matching endpoint replacements",
                kind: ParamKind::ViaMoves,
            },
            Param {
                name: "replacements",
                required: false,
                summary: "Existing track UUIDs and replacement paths, validated with the new route in one edit; retained widths/layers and existing connections are enforced",
                kind: ParamKind::TrackReplacements,
            },
            Param {
                name: "layer_changes",
                required: false,
                summary: "Interior vertices where a via switches the route to another copper layer, in increasing order",
                kind: ParamKind::LayerChanges,
            },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via pad diameter in integer nanometers; omitted uses the board preference",
                kind: ParamKind::ViaDiameter,
            },
            Param {
                name: "via_drill_nm",
                required: false,
                summary: "Via drill diameter in integer nanometers, smaller than the pad; omitted uses the board preference",
                kind: ParamKind::ViaDrill,
            },
            Param {
                name: "round_joints",
                required: false,
                summary: "With `corner_radius_nm` and `remove_loops`, also round the corner where the route's first or last point ends on exactly one remaining straight track of the same width. That track is shortened in the same undo step. A joint at a pad, a via, a branch or a locked track, or without room, stays sharp. The arcs are listed in `arc_ids`; defaults to false",
                kind: ParamKind::Flag,
            },
            Param {
                name: "remove_loops",
                required: false,
                summary: "Remove redundant old loop spans (splitting straight segments at interior contact points when needed) in the same undo step; keep wider paths, locked copper, displaced copper, copper touching a pour that may carry the island's net, and paths with internal vias that have an explicit net assignment (including board-local nets) or a test-point mark",
                kind: ParamKind::Flag,
            },
            Param {
                name: "remove_vias",
                required: false,
                summary: "When remove_loops is true, also remove redundant internal old vias along replaced loop spans (default true); when false, preserve loop chains that contain an internal old via",
                kind: ParamKind::Flag,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Preview `pcb.add_tracks` without changing revision or history; set both `dry_run` and `remove_loops` to true to preview loop removals (`dry_run: true` alone skips loop removal and reports added copper plus any teardrops dropped by regeneration)",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: ADD_VIA,
        title: "Place Via",
        summary: "Place one standalone via, through the whole board or between two copper layers, in one undo step. Refused if its pad would join two different nets or enter a footprint rule area that forbids vias. Returns the new via ID as `via_id`.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "target",
                required: false,
                summary: "Explicit scoped net target; omission follows contacted copper",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "at", required: true, summary: "Via center in integer nanometers", kind: ParamKind::Point },
            Param { name: "via_diameter_nm", required: false, summary: "Via pad diameter in integer nanometers", kind: ParamKind::ViaDiameter },
            Param {
                name: "via_drill_nm",
                required: false,
                summary: "Via drill diameter in integer nanometers, smaller than the pad",
                kind: ParamKind::ViaDrill,
            },
            Param {
                name: "span",
                required: false,
                summary: "Copper layers a blind or buried via runs between, by layer UUID; omit for a via through the whole board",
                kind: ParamKind::ViaSpan,
            },
        ],
    },
    Command {
        id: ADD_VIA_ARRAY,
        title: "Place Via Array",
        summary: "Place standalone vias in a straight line or evenly around a circle. The whole array is one undo step; a bad position or new short refuses the whole array.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "origin", required: true, summary: "First linear position or circular center in board nanometers", kind: ParamKind::Point },
            Param { name: "count", required: true, summary: "Number of new vias, including the first", kind: ParamKind::ViaArrayCount },
            Param {
                name: "step",
                required: false,
                summary: "Nonzero linear displacement in nanometers; give either step or radius_nm",
                kind: ParamKind::DisplacementPoint,
            },
            Param {
                name: "radius_nm",
                required: false,
                summary: "Circle radius in nanometers; starts at +X, advancing toward +Y. Give either radius_nm or step",
                kind: ParamKind::ViaArrayRadius,
            },
            Param {
                name: "via_diameter_nm",
                required: true,
                summary: "Pad diameter of every via in integer nanometers",
                kind: ParamKind::ViaDiameter,
            },
            Param {
                name: "via_drill_nm",
                required: true,
                summary: "Drill diameter of every via in integer nanometers, smaller than the pad",
                kind: ParamKind::ViaDrill,
            },
            Param {
                name: "span",
                required: false,
                summary: "Copper layers a blind or buried via runs between, by layer UUID; omit for a via through the whole board",
                kind: ParamKind::ViaSpan,
            },
        ],
    },
    Command {
        id: MOVE_TRACKS,
        title: "Move Tracks",
        summary: "Move addressed tracks and vias by one displacement, keeping sizes and layers, in one undo step. Refused if moved copper would join two different nets.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "tracks", required: false, summary: "Unique track segment UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "vias", required: false, summary: "Unique via UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "dx_nm", required: true, summary: "Horizontal displacement in integer nanometers", kind: ParamKind::Displacement },
            Param { name: "dy_nm", required: true, summary: "Vertical displacement in integer nanometers", kind: ParamKind::Displacement },
        ],
    },
    Command {
        id: RESHAPE_TRACKS,
        title: "Reshape Tracks",
        summary: "Set new start and end points for addressed track segments in one undo step, keeping layers and widths. A segment cannot collapse. Shorts are refused unless a connected highlight drag explicitly allows copper collisions.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "mode",
                required: false,
                summary: "Use highlight, walkaround, shove or shove_vias for a connected drag of up to 256 segments. Every mode runs with pours enabled; a via touching a pour of its own net stays fixed.",
                kind: ParamKind::DragMode,
            },
            Param {
                name: "allow_copper_collisions",
                required: false,
                summary: "Permit clearance violations and copper overlaps, including shorts, in a connected highlight drag. Use pcb.check_design after placement for collision details.",
                kind: ParamKind::Flag,
            },
            Param {
                name: "allow_clearance_violations",
                required: false,
                summary: "In highlight mode, allow copper-clearance violations while preserving locks, direct contacts and net isolation",
                kind: ParamKind::Flag,
            },
            Param {
                name: "tracks",
                required: true,
                summary: "Each track UUID with its start, end and optional intermediate bends for a connected drag",
                kind: ParamKind::TrackEnds,
            },
            Param {
                name: "remove_loops",
                required: false,
                summary: "Remove redundant old loops closed by the reshaped tracks while keeping locked copper, wider paths, and copper needed for surviving connections or pours",
                kind: ParamKind::Flag,
            },
            Param {
                name: "remove_vias",
                required: false,
                summary: "Allow loop removal to delete redundant internal old vias along removed loops (defaults to true when remove_loops is set)",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: REPLACE_TRACK_PATH,
        title: "Replace Track Path",
        summary: "Replace one connected run of track segments with a new path between the same two free ends, in one undo step. Refused with the board unchanged if the tracks are not one unbranched run on one layer, a segment is locked, the path does not start and end exactly at the run's free ends, or the new copper would join two different nets or enter a footprint rule area that forbids tracks. Returns the removed and added track IDs; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "tracks",
                required: true,
                summary: "Unique track segment UUIDs of one connected run; consecutive segments share an end point",
                kind: ParamKind::TrackIds,
            },
            Param {
                name: "points",
                required: true,
                summary: "Ordered path vertices in integer nanometers; the first and last must be the run's two free ends, in either order",
                kind: ParamKind::TrackPath,
            },
            Param {
                name: "layer",
                required: false,
                summary: "Copper layer UUID for the new path; omitted keeps the run's layer",
                kind: ParamKind::DrawingId,
            },
            Param {
                name: "width_nm",
                required: false,
                summary: "Track width in integer nanometers; omitted keeps the run's width, and a run of mixed widths needs it",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Validate and report the replacement without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: TUNE_TRACK_LENGTH,
        title: "Tune Track Length",
        summary: "Replace one straight track segment with a meander of 45-degree corners that adds a set length, brings a net or a pad-to-pad path (measured as pcb.measure_routes does) to a target length, or brings a matching-group member to its group's target (a signal path member's longest unshared segment by default), in one undo step through pcb.replace_track_path. Refused with the board unchanged if the segment is too short, the length falls outside the amplitude limits, or a bump would come within clearance of other copper or the board edge. Reports the bumps, the length added and the remaining error; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "track",
                required: false,
                summary: "UUID of the straight track segment to tune; required unless group and member name a signal path member, whose default segment (the longest straight track that only it uses, named in pcb.matching_group_report) is then tuned",
                kind: ParamKind::TrackId,
            },
            Param {
                name: "add_length_nm",
                required: false,
                summary: "Centerline length to add in integer nanometers; give exactly one of this, target_length_nm and group",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "target_length_nm",
                required: false,
                summary: "Routed length to reach in integer nanometers, for the net in target or between from and to; give exactly one of this, add_length_nm and group",
                kind: ParamKind::RuleLength,
            },
            Param { name: "target", required: false, summary: "Scoped net target whose length target_length_nm sets", kind: ParamKind::ClassTarget },
            Param { name: "from", required: false, summary: "Pad the measured path starts at; give with to", kind: ParamKind::PadAddress },
            Param { name: "to", required: false, summary: "Pad the measured path ends at; give with from", kind: ParamKind::PadAddress },
            Param {
                name: "group",
                required: false,
                summary: "Matching group UUID whose target, as pcb.matching_group_report computes it, the member is tuned to; give with member instead of add_length_nm or target_length_nm",
                kind: ParamKind::ClassId,
            },
            Param {
                name: "member",
                required: false,
                summary: "The group's member to tune, as stored: {\"kind\":\"net\",\"net\":<uuid>} or {\"kind\":\"path\",\"from\":<pad>,\"to\":<pad>}; the track must be on its measured path, and a path member's default segment is tuned when track is omitted. A pair member is refused; tune it with pcb.tune_pair_length",
                kind: ParamKind::MatchingMember,
            },
            Param {
                name: "amplitude_max_nm",
                required: true,
                summary: "Largest bump height, segment centerline to bump centerline, in integer nanometers; a cap for the spread layout",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "at_most",
                required: false,
                summary: "With add_length_nm only: treat it as a cap, so where the segment cannot hold it within amplitude_max_nm the meander adds the most it holds, every bump at amplitude_max_nm",
                kind: ParamKind::Flag,
            },
            Param {
                name: "amplitude_min_nm",
                required: false,
                summary: "Smallest bump height; omitted, and never less than, width plus spacing plus one corner cut",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "from_nm",
                required: false,
                summary: "Distance along the segment from its start point before which no bump begins; omitted is 0",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "to_nm",
                required: false,
                summary: "Distance along the segment from its start point after which no bump ends, above from_nm; omitted is the segment's end",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "spacing_nm",
                required: false,
                summary: "Edge-to-edge gap between parallel parts of the meander; omitted uses the larger of the clearance rule between the track's net and itself and three track widths",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "chamfer_nm",
                required: false,
                summary: "Length of each 45-degree corner cut along its legs, 1 nm to half of width plus spacing; omitted uses half",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "side",
                required: false,
                summary: "Side bumps rise on, looking along the segment from its start point to its end point on screen (y down): left (default), right or both alternating, starting left. A segment drawn left to right has left above it",
                kind: ParamKind::MeanderSide,
            },
            Param {
                name: "layout",
                required: false,
                summary: "spread (default): the lowest amplitude that reaches the length, bumps spread along the segment; packed: the fewest bumps up to amplitude_max_nm, packed in the middle",
                kind: ParamKind::MeanderLayout,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Plan, check and report the meander without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: TUNE_PAIR_LENGTH,
        title: "Tune Differential Pair Length",
        summary: "Meander both tracks of one straight differential-pair run together, keeping the pair's gap through every corner, to add a set length, bring the pair's mean length (as matching groups measure a pair member) to a target, or bring the pair's matching-group member to its group's target, in one undo step through pcb.replace_track_path. The two tracks must be parallel segments of the pair's positive and negative nets on one layer at one width, side by side; the meander is planned on their centerline and adds no skew beyond grid rounding. Refused with the board unchanged if the tracks do not form one coupled run, the length falls outside the amplitude limits, or a bump would come within clearance of other copper or the board edge (the object named). Reports the bumps, each track's added length, the added skew and, for a target, both sides' lengths and skew before and after; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "pair", required: true, summary: "UUID of a saved differential pair from net inspection", kind: ParamKind::PairId },
            Param {
                name: "positive_track",
                required: true,
                summary: "UUID of the straight track segment of the pair's positive net to tune",
                kind: ParamKind::TrackId,
            },
            Param {
                name: "negative_track",
                required: true,
                summary: "UUID of the straight track segment of the pair's negative net beside it, parallel, on the same layer and at the same width",
                kind: ParamKind::TrackId,
            },
            Param {
                name: "add_length_nm",
                required: false,
                summary: "Length to add to each track in integer nanometers; give exactly one of this, target_length_nm and group",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "target_length_nm",
                required: false,
                summary: "Mean routed length of the pair's two sides to reach in integer nanometers, each side measured between its two pads; give exactly one of this, add_length_nm and group",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "group",
                required: false,
                summary: "Matching group UUID whose target, as pcb.matching_group_report computes it, the pair is tuned to; give with member instead of add_length_nm or target_length_nm",
                kind: ParamKind::ClassId,
            },
            Param {
                name: "member",
                required: false,
                summary: "The pair's member of the group, as stored: {\"kind\":\"pair\",\"pair\":<uuid>} for the same pair",
                kind: ParamKind::MatchingPairMember,
            },
            Param {
                name: "amplitude_max_nm",
                required: true,
                summary: "Largest bump height, pair centerline to bump centerline, in integer nanometers; a cap for the spread layout",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "at_most",
                required: false,
                summary: "With add_length_nm only: treat it as a cap, so where the pair's side-by-side stretch cannot hold it within amplitude_max_nm the meander adds the most it holds, every bump at amplitude_max_nm",
                kind: ParamKind::Flag,
            },
            Param {
                name: "amplitude_min_nm",
                required: false,
                summary: "Smallest bump height; omitted, and never less than, the pair's copper width (two widths plus the gap) plus spacing plus one corner cut",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "spacing_nm",
                required: false,
                summary: "Edge-to-edge gap between neighbouring legs of the meander, outer track to outer track; omitted uses the larger, over the pair's two nets, of the clearance rule between the net and itself and three track widths",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "chamfer_nm",
                required: false,
                summary: "Length of each 45-degree corner cut along the centerline's legs, 1 nm to half of the pair's copper width plus spacing; omitted uses half",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "side",
                required: false,
                summary: "Side bumps rise on, looking along the positive track from its start point to its end point on screen (y down): left (default), right or both alternating, starting left",
                kind: ParamKind::MeanderSide,
            },
            Param {
                name: "layout",
                required: false,
                summary: "spread (default): the lowest amplitude that reaches the length, bumps spread along the run; packed: the fewest bumps up to amplitude_max_nm, packed in the middle",
                kind: ParamKind::MeanderLayout,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Plan, check and report both meandered tracks without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: PROPOSE_PARALLEL_RUN_FIX,
        title: "Propose Parallel Run Spacing Fix",
        summary: "Propose or apply a geometric parallel-run spacing fix. Resolves a same-layer or neighbouring-layer parallel-run DRC violation between two nets in one undo step through pcb.replace_track_path by shifting one net's straight run outward (with 45-degree transitions) to the smallest applicable gap at which the violated saved limit(s) stop applying. Checks copper clearance, board edge clearance, footprint rule areas, contacts, and parallel-run regressions before returning. This is a geometric spacing helper and estimates no coupling or crosstalk. Requires a qualifying violation and a movable straight run with room; defaults to dry_run: true, or pass dry_run: false to apply.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "nets",
                required: false,
                summary: "Two distinct scoped net targets with a parallel-run violation; give either nets or tracks",
                kind: ParamKind::ParallelRunNets,
            },
            Param {
                name: "tracks",
                required: false,
                summary: "Distinct track UUIDs naming copper on both nets of a parallel-run violation (such as the items from a parallel_run DRC finding); give either tracks or nets",
                kind: ParamKind::TrackIds,
            },
            Param {
                name: "layer",
                required: false,
                summary: "Copper layer UUID when the two nets violate parallel-run limits on more than one layer or layer pair",
                kind: ParamKind::DrawingId,
            },
            Param {
                name: "move_net",
                required: false,
                summary: "Scoped net target choosing which of the two nets to space outward; omitted tries both nets and picks the first with room",
                kind: ParamKind::ClassTarget,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Plan, self-check and report the spacing proposal without changing the board, revision or history (default true); pass false to apply as one undo step",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: ROUTE_PAIR,
        title: "Route Differential Pair",
        summary: "Route both tracks of a saved differential pair along one centerline in one undo step. The centerline runs at multiples of 45 degrees with turns of at most 90 degrees except for straight reversals at via pairs; the tracks are offset either side of it at width plus gap center to center, mitred at bends so the gap stays constant, and each joins its start pad (and optional end pad) in up to three 45-degree or straight segments. At each layer_changes vertex both tracks step out at 45 degrees to a through via pair placed symmetrically about the centerline, at least a via diameter plus the pair's clearance apart, and continue on the new layer. corner_radius_nm rounds those bends into concentric arcs, so the gap stays constant through them, and the steps at pads and vias into arcs of at most that radius. A segment in sideways_steps shifts the route sideways and keeps its direction, with two opposite arcs that turn less than 45 degrees when the shift is small. Refused with the board unchanged if a pad is not on its member's net, gap_nm is below the clearance between the pair's nets, a bend is too tight for the pitch or has no room for the corner radius, a layer change turns other than straight ahead or straight back, has too little room for its via pitch or goes to a layer no via spans, or any track or via would come within clearance of other copper or the board edge (the obstacle named). Reports both paths, coupled and fan-in lengths, via pairs with their span and barrel length, and each net's routed length as pcb.measure_routes measures it, skew counting via barrels; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "pair", required: true, summary: "UUID of a saved differential pair from net inspection", kind: ParamKind::PairId },
            Param { name: "layer", required: true, summary: "Copper layer UUID for both tracks", kind: ParamKind::DrawingId },
            Param {
                name: "centerline",
                required: true,
                summary: "Ordered centerline vertices in integer nanometers, between the two tracks; segments horizontal, vertical or at 45 degrees",
                kind: ParamKind::TrackPath,
            },
            Param { name: "width_nm", required: true, summary: "Width of each track in integer nanometers", kind: ParamKind::TrackWidth },
            Param {
                name: "gap_nm",
                required: true,
                summary: "Edge-to-edge gap between the two coupled tracks in integer nanometers; at least the clearance between the pair's nets",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "start_positive",
                required: true,
                summary: "Pad on the pair's positive net where its track starts",
                kind: ParamKind::LandAddress,
            },
            Param {
                name: "start_negative",
                required: true,
                summary: "Pad on the pair's negative net where its track starts",
                kind: ParamKind::LandAddress,
            },
            Param {
                name: "end_positive",
                required: false,
                summary: "Pad on the positive net the track fans out to at the centerline's end; give with end_negative",
                kind: ParamKind::LandAddress,
            },
            Param {
                name: "end_negative",
                required: false,
                summary: "Pad on the negative net the track fans out to at the centerline's end; give with end_positive",
                kind: ParamKind::LandAddress,
            },
            Param {
                name: "corner_radius_nm",
                required: false,
                summary: "Round the bends of the coupled tracks: centerline radius of the inner track's arc in integer nanometers, the outer track bending about the same center; omitted keeps sharp corners",
                kind: ParamKind::CornerRadius,
            },
            Param {
                name: "sideways_steps",
                required: false,
                summary: "Centerline segments that shift the route sideways and keep its direction, by the index of their first point; the segment may then have any angle, and its second point is the distance ahead and sideways. early takes the step right after the first point instead of right before the second. Refused, naming the distance ahead that is needed, when the second point is too near for the corner radius",
                kind: ParamKind::SidewaysSteps,
            },
            Param {
                name: "layer_changes",
                required: false,
                summary: "Centerline vertices, after the first and in increasing order, where a through via pair takes both tracks to another copper layer; the centerline must run straight on or straight back through each, and a change at the last vertex ends both tracks on their vias",
                kind: ParamKind::LayerChanges,
            },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via pad diameter for layer changes in integer nanometers; omitted uses the net class at the start pads, else the board preference",
                kind: ParamKind::ViaDiameter,
            },
            Param {
                name: "via_drill_nm",
                required: false,
                summary: "Via drill diameter for layer changes in integer nanometers, smaller than the pad; omitted uses the net class at the start pads, else the board preference",
                kind: ParamKind::ViaDrill,
            },
            Param {
                name: "start_converge",
                required: false,
                summary: "Where the tracks from the start pads turn towards each other: pads (a 45-degree leg next to the pads, then straight into the coupled run) or pair (straight out of the pads, then a 45-degree leg next to the coupled run). Omitted takes pads unless that comes within clearance of other copper",
                kind: ParamKind::PairConverge,
            },
            Param {
                name: "end_converge",
                required: false,
                summary: "As start_converge, for the fans to the end pads",
                kind: ParamKind::PairConverge,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Plan, check and report both tracks without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: ROUTE_BUNDLE,
        title: "Route Nets Side by Side",
        summary: "Route 2 to 32 nets side by side along one centerline in one undo step, such as a memory or display bus. The centerline runs at multiples of 45 degrees with turns of at most 90 degrees; every net gets one track beside it, mitred at bends so neighbouring tracks stay gap_nm apart, and joins its start (and optional end) in at most two 45-degree or straight segments. Tracks keep the order their starts lie in across the first segment. corner_radius_nm rounds those bends into concentric arcs, so the gaps stay constant through them. Refused with the board unchanged if two nets would have to cross, two starts share a net, an end is on another net than its start, gap_nm is below the clearance between two neighbours, a bend is too tight or has no room for the corner radius, or a track would come within clearance of another, of other copper or of the board edge (named). Reports each net's lane, points, lengths and tracks; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "layer", required: true, summary: "Copper layer UUID for all tracks", kind: ParamKind::DrawingId },
            Param {
                name: "starts",
                required: true,
                summary: "Where each net's track starts, one per net: {footprint, pad}, {via} or {track, at: start or end}",
                kind: ParamKind::BundleJoints,
            },
            Param {
                name: "ends",
                required: false,
                summary: "Where each track ends, in the order of starts and on the same nets; omit to stop beside the centerline's last point",
                kind: ParamKind::BundleJoints,
            },
            Param {
                name: "centerline",
                required: true,
                summary: "Ordered vertices of the middle of the bundle in integer nanometers; segments horizontal, vertical or at 45 degrees",
                kind: ParamKind::TrackPath,
            },
            Param {
                name: "gap_nm",
                required: true,
                summary: "Edge-to-edge gap between neighbouring tracks in integer nanometers; at least the clearance between their nets",
                kind: ParamKind::CopperGap,
            },
            Param {
                name: "pair_gap_nm",
                required: false,
                summary: "Edge-to-edge gap between the two nets of each saved differential pair in the bundle, in integer nanometers; gap_nm then separates the pairs and single tracks. Both nets must lie in neighbouring lanes. Omit to use gap_nm between all neighbours",
                kind: ParamKind::CopperGap,
            },
            Param {
                name: "wide_starts",
                required: false,
                summary: "Nets to lay wide_gap_nm from their neighbours on both sides, such as a clock or strobe: their indices in starts, counted from 0. With pair_gap_nm, either net of a saved differential pair stands for the pair, whose own gap stays pair_gap_nm",
                kind: ParamKind::BundleStartIndices,
            },
            Param {
                name: "wide_gap_nm",
                required: false,
                summary: "Edge-to-edge gap on both sides of each net in wide_starts, in integer nanometers, in place of gap_nm; needs wide_starts",
                kind: ParamKind::CopperGap,
            },
            Param {
                name: "keep_start_spacing",
                required: false,
                summary: "Keep neighbouring tracks as far apart as their starts, measured across the first segment, until they close up for their ends. Starts closer together than the gap asked for spread to that gap, and a pair with pair_gap_nm closes up to it. Omit to close up to the gaps right after the starts",
                kind: ParamKind::Flag,
            },
            Param {
                name: "width_nm",
                required: false,
                summary: "Width of every track in integer nanometers; omit to use each net's preferred width",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "corner_radius_nm",
                required: false,
                summary: "Round the bends: centerline radius of the innermost track's arc in integer nanometers; the other tracks turn about the same centre. The bends beside pads get at most this radius. Omit for sharp bends",
                kind: ParamKind::CornerRadius,
            },
            Param {
                name: "sideways_steps",
                required: false,
                summary: "Centerline segments that shift the bundle sideways and keep its direction, as for pcb.route_pair: the index of their first point, and early to take the step right after it instead of right before the second. The segment may have any angle. Refused, naming the distance ahead that is needed, when the second point is too near for the bends",
                kind: ParamKind::SidewaysSteps,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Plan, check and report the tracks without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: MERGE_TRACKS,
        title: "Merge Tracks",
        summary: "Merge addressed collinear segments sharing a free end, and stacked duplicates, of one layer and width in one undo step. The lowest UUID survives with the merged ends. Locked segments and ends at a junction, via or pad stay unchanged. Returns the full diff; dry_run changes nothing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "tracks", required: true, summary: "Unique track segment UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "dry_run", required: false, summary: "Report the full diff without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: GLOSS_TRACKS,
        title: "Gloss Tracks",
        summary: "Pull-tight gloss addressed tracks in one undo step. Keeps homotopy class, 45° postures and clearance; locked, differential-pair, length-matched segments and ends at a junction, via or pad stay unchanged. Returns the full diff; dry_run changes nothing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "tracks", required: true, summary: "Unique track segment UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "scope", required: false, summary: "Gloss scope: selected tracks only (default: selected)", kind: ParamKind::GlossScope },
            Param {
                name: "strength",
                required: false,
                summary: "Gloss strength: off (merge only), weak, or strong (default: strong)",
                kind: ParamKind::GlossStrength,
            },
            Param { name: "dry_run", required: false, summary: "Report the full diff without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: RETRACE_TRACKS,
        title: "Retrace Tracks",
        summary: "Reapply width rules to selected tracks in one undo step. Preview with dry_run, then submit reviewed changes. Widen only by default; match_preferred permits narrowing and largest_fit permits partial fits.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "tracks", required: false, summary: "Selected track UUIDs", kind: ParamKind::RetraceIds },
            Param { name: "target", required: false, summary: "One scoped net", kind: ParamKind::ClassTarget },
            Param { name: "targets", required: false, summary: "Selected scoped nets", kind: ParamKind::RetraceTargets },
            Param { name: "all_routes", required: false, summary: "Select all straight tracks on the board", kind: ParamKind::Flag },
            Param { name: "match_preferred", required: false, summary: "Allow narrowing to match preferred width", kind: ParamKind::Flag },
            Param { name: "largest_fit", required: false, summary: "Allow partial fit up to preferred width", kind: ParamKind::Flag },
            Param {
                name: "reviewed",
                required: false,
                summary: "Subset of preview changes keyed by track UUID for apply",
                kind: ParamKind::RetraceReview,
            },
            Param {
                name: "widen",
                required: false,
                summary: "Optional steps_nm mapping copper layer UUIDs to widths in nm",
                kind: ParamKind::RetraceWiden,
            },
            Param {
                name: "widen_scope",
                required: false,
                summary: "Segment (default) or selected unbranched whole_track",
                kind: ParamKind::RetraceScope,
            },
            Param { name: "dry_run", required: false, summary: "Report without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: STRAIGHTEN_TRACKS,
        title: "Straighten Tracks",
        summary: "Remove needless corners and detours from addressed tracks, or from every track of one net, in one undo step. Routes keep their layer, width and clearances, and every pad, via, branch and zone they touch; nothing else moves. Locked tracks, differential pairs and length-matched nets are left alone and listed in skipped. Returns length, corners and segments per net; dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "tracks",
                required: false,
                summary: "Unique track segment UUIDs from board inspection; exclusive with target",
                kind: ParamKind::TrackIds,
            },
            Param {
                name: "target",
                required: false,
                summary: "One scoped net whose tracks are straightened; exclusive with tracks",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "dry_run", required: false, summary: "Report the result without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: WIDEN_NECKS,
        title: "Widen Necked Tracks",
        summary: "Return straight track segments narrower than their net's preferred width to that width where the full width fits, in one undo step. Centerlines stay; wider copper keeps every clearance, the board edge and rule areas, and touches nothing new. Sections that stay narrow name the object or rule that limits them. Locked tracks, differential pairs and length-matched nets are left alone and listed in skipped. Preview with dry_run (whole board, tracks or one target net), then apply the reviewed tracks with the preview's revision; a selection that no longer fits is refused with no edit.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "tracks",
                required: false,
                summary: "Unique track segment UUIDs from board inspection; required to apply. Exclusive with target",
                kind: ParamKind::TrackIds,
            },
            Param {
                name: "target",
                required: false,
                summary: "One scoped net whose tracks are previewed; exclusive with tracks",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "dry_run", required: false, summary: "Report the sections without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: SET_TRACK_WIDTH,
        title: "Set Track Width",
        summary: "Give addressed track segments one width, in one undo step. Refused if wider copper would join two different nets.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "tracks", required: true, summary: "Unique track segment UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "width_nm", required: true, summary: "Track width in integer nanometers", kind: ParamKind::TrackWidth },
        ],
    },
    Command {
        id: SET_PROPERTY,
        title: "Set Object Property",
        summary: "Set one property on tracks and vias in one undo step. Tracks take width_nm; vias take diameter_nm and drill_nm; both take locked. Every listed object must have the property, or nothing changes. Refused if resized copper would join two different nets or a resized object is locked. Returns property_edit counts and each changed object's old and new values. dry_run runs the same checks without editing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "ids", required: true, summary: "Unique track segment and via UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "property", required: true, summary: "Property to set on every listed object", kind: ParamKind::BoardProperty },
            Param {
                name: "value",
                required: true,
                summary: "New value: integer nanometers for a size, true or false for locked",
                kind: ParamKind::BoardPropertyValue,
            },
            Param {
                name: "max_objects",
                required: false,
                summary: "Refuse the whole selection above this count, including objects already at the value",
                kind: ParamKind::PropertyCap,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Check and report the edit without changing revision or history",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: SET_VIA_NET,
        title: "Assign Via Net",
        summary: "Set explicit via net intent, or clear it with automatic:true. Conflicting contact is refused atomically.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "vias", required: true, summary: "Unique existing via UUIDs", kind: ParamKind::TrackIds },
            Param { name: "target", required: false, summary: "Active scoped net or current derived anchor", kind: ParamKind::ClassTarget },
            Param { name: "automatic", required: false, summary: "True clears explicit assignment; exclusive with target", kind: ParamKind::Closed },
        ],
    },
    Command {
        id: SET_VIA_PROTECTION,
        title: "Set Via Protection",
        summary: "Set vias or the board default to open, tented, plugged or filled (IPC-4761) in one undo step; null follows or clears the board default. Tented faces get no solder-mask opening; fabrication lists protected vias.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "vias", required: false, summary: "Unique existing via UUIDs; exclusive with board_default", kind: ParamKind::TrackIds },
            Param {
                name: "board_default",
                required: false,
                summary: "True sets the board default instead of addressed vias",
                kind: ParamKind::Closed,
            },
            Param {
                name: "protection",
                required: true,
                summary: "Protection name, or null to follow or clear the board default",
                kind: ParamKind::ViaProtection,
            },
        ],
    },
    Command {
        id: SET_VIA_SIZE,
        title: "Set Via Size",
        summary: "Give addressed vias one pad diameter and drill, in one undo step. Refused if a larger pad would join two different nets.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "vias", required: true, summary: "Unique via UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "via_diameter_nm", required: true, summary: "Via pad diameter in integer nanometers", kind: ParamKind::ViaDiameter },
            Param {
                name: "via_drill_nm",
                required: true,
                summary: "Via drill diameter in integer nanometers, smaller than the pad",
                kind: ParamKind::ViaDrill,
            },
        ],
    },
    Command {
        id: SET_VIA_SPAN,
        title: "Set Via Span",
        summary: "Set the copper layers that addressed vias run between, or make them go through the whole board, in one undo step. Refused if it would join two different nets. Tracks on layers the via no longer reaches stay and lose their connection to it.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "vias", required: true, summary: "Unique via UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param {
                name: "span",
                required: true,
                summary: "The first and last copper layer by UUID, in either order, or null for a via through the whole board",
                kind: ParamKind::ViaSpanOrThrough,
            },
        ],
    },
    Command {
        id: ALIGN_FOOTPRINTS,
        title: "Align Footprints",
        summary: "Align or distribute footprints. Align by bounds, optionally to a fixed reference. Distribute by equal gaps within the outer bounds or by exact origin pitch. Track ends follow moving pads. Edits that join two nets are refused; courtyard overlaps with neighbours are reported as warnings, not refused, except by a committed exact-pitch distribution, which answers like other copper edits. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { required: true, name: "footprints", summary: "Unique placed footprint IDs from board inspection", kind: ParamKind::FootprintIds },
            Param { required: true, name: "mode", summary: "How to align or distribute them", kind: ParamKind::AlignMode },
            Param {
                required: false,
                name: "pitch_nm",
                summary: "Positive origin spacing for distribute_x or distribute_y (two or more footprints), starting at the smallest axis coordinate. Ties follow footprint request order. Omit for equal gaps by bounds (three or more).",
                kind: ParamKind::FootprintPitch,
            },
            Param {
                required: false,
                name: "reference_footprint",
                summary: "Fixed footprint ID for edge or center alignment only. A locked reference is allowed and is never moved, even if listed in footprints. Select at least one other footprint.",
                kind: ParamKind::FootprintId,
            },
            MOVE_DRY_RUN,
        ],
    },
    Command {
        id: ARRANGE_ON_CIRCLE,
        title: "Arrange Footprints on Circle",
        summary: "Place footprints at even angles around a point, spread over the full circle or a set step apart, and optionally turn each one to face the center or away from it. Positions round to the nanometer and rotations to whole degrees. Track ends follow moving pads; edits that join two nets or move a locked footprint are refused. The reply's placement lists each footprint's place, in order; courtyard overlaps are reported as warnings. One undo step.",
        params: &[
            BOARD,
            Param { required: true, name: "footprints", summary: "2 to 512 placed footprint IDs", kind: ParamKind::CircleFootprintIds },
            Param { required: true, name: "center", summary: "Center of the circle in board coordinates", kind: ParamKind::Point },
            Param {
                required: true,
                name: "radius_nm",
                summary: "Distance from the center to each footprint's origin",
                kind: ParamKind::CircleRadius,
            },
            Param {
                required: false,
                name: "start_mdeg",
                summary: "Angle of the first footprint in thousandths of a degree, counterclockwise from the right. Default 0",
                kind: ParamKind::CircleStart,
            },
            Param {
                required: false,
                name: "step_mdeg",
                summary: "Angle between footprints in thousandths of a degree. Omit to spread them evenly over the full circle",
                kind: ParamKind::CircleStep,
            },
            Param { required: false, name: "clockwise", summary: "Place them clockwise instead of counterclockwise", kind: ParamKind::Flag },
            Param {
                required: false,
                name: "facing",
                summary: "keep each rotation (default), or turn the side that is up at rotation 0 to the center or outward",
                kind: ParamKind::CircleFacing,
            },
            Param {
                required: false,
                name: "rotation",
                summary: "Extra counterclockwise turn of each footprint in whole degrees, with facing center or outward",
                kind: ParamKind::BoardRotation,
            },
            Param {
                required: false,
                name: "order",
                summary: "given by the request (default), by reference, or current for the order they already have around the center",
                kind: ParamKind::CircleOrder,
            },
            MOVE_DRY_RUN,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: PLACE_FOOTPRINT_ARRAY,
        title: "Place Footprint Array",
        summary: "Place a grid or circular array of footprints. Repeat unlocked footprints with fresh stable identities and matching schematic counterparts in one undo step. Positions are exact to 1 nm; each copy keeps the source side and rotation (plus the step angle for rotated circular arrays). dry_run: true returns the full planned change without editing.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "footprints",
                summary: "1 to 64 unique unlocked placed footprint IDs to repeat",
                kind: ParamKind::ArrayFootprintIds,
            },
            Param { required: true, name: "kind", summary: "grid or circular", kind: ParamKind::FootprintArrayKind },
            Param {
                required: false,
                name: "coordinate_frame",
                summary: "board_zero (default) or placement_origin",
                kind: ParamKind::ArrayCoordinateFrame,
            },
            Param {
                required: false,
                name: "rows",
                summary: "Grid row count (1 to 256; rows * columns must be 2 to 256)",
                kind: ParamKind::ArrayGridAxis,
            },
            Param {
                required: false,
                name: "columns",
                summary: "Grid column count (1 to 256; rows * columns must be 2 to 256)",
                kind: ParamKind::ArrayGridAxis,
            },
            Param {
                required: false,
                name: "row_pitch_nm",
                summary: "Signed vertical pitch between grid rows in nanometers (nonzero when rows > 1)",
                kind: ParamKind::ArrayPitch,
            },
            Param {
                required: false,
                name: "column_pitch_nm",
                summary: "Signed horizontal pitch between grid columns in nanometers (nonzero when columns > 1)",
                kind: ParamKind::ArrayPitch,
            },
            Param {
                required: false,
                name: "anchor",
                summary: "Grid corner held at the source selection: top_left (default), top_right, bottom_left or bottom_right",
                kind: ParamKind::ArrayGridAnchor,
            },
            Param {
                required: false,
                name: "count",
                summary: "Total circular array instances including the source selection (2 to 256)",
                kind: ParamKind::ArrayCircularCount,
            },
            Param {
                required: false,
                name: "center",
                summary: "Circular array center in nanometers in the chosen coordinate_frame",
                kind: ParamKind::Point,
            },
            Param {
                required: false,
                name: "step_mdeg",
                summary: "Angle step between circular copies in thousandths of a degree; omit for an even full-circle spread",
                kind: ParamKind::CircleStep,
            },
            Param {
                required: false,
                name: "clockwise",
                summary: "Place circular copies clockwise instead of counterclockwise (default false)",
                kind: ParamKind::Flag,
            },
            Param {
                required: false,
                name: "rotate_copies",
                summary: "Rotate each circular copy by its angular step (default true)",
                kind: ParamKind::Flag,
            },
            MOVE_DRY_RUN,
            EXPECTED_REVISION,
        ],
    },
    Command {
        id: SWAP_FOOTPRINTS,
        title: "Swap Footprints",
        summary: "Exchange the position, rotation and side of two placed footprints. Track ends follow the moving pads as in an ordinary move; edits that join two nets or move a locked footprint are refused, and courtyard overlaps with neighbours are reported as warnings. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                required: true,
                name: "footprints",
                summary: "The two placed footprint IDs from board inspection",
                kind: ParamKind::FootprintIds,
            },
            MOVE_DRY_RUN,
        ],
    },
    Command {
        id: SET_RULES,
        title: "Set Board Rules",
        summary: "Replace board defaults in one undo step; null restores built-in defaults. Preferences must satisfy hard limits.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "rules",
                required: true,
                summary: "Complete board default values, or null to remove authored defaults",
                kind: ParamKind::BoardRules,
            },
            Param {
                name: "min_plated_drill_nm",
                required: false,
                summary: "Minimum plated circular pad drill diameter in nanometers; 0 disables the check",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_plated_drill_nm",
                required: false,
                summary: "Maximum plated circular pad drill diameter in nanometers; defaults to 100000000 nm",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_plated_slot_width_nm",
                required: false,
                summary: "Minimum plated slot finished width in nanometers; 0 disables the check",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_plated_slot_width_nm",
                required: false,
                summary: "Maximum plated slot finished width in nanometers; defaults to 100000000 nm",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_non_plated_drill_nm",
                required: false,
                summary: "Minimum non-plated hole diameter in nanometers; 0 disables the check",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_non_plated_drill_nm",
                required: false,
                summary: "Maximum non-plated hole diameter in nanometers; defaults to 100000000 nm",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_non_plated_slot_width_nm",
                required: false,
                summary: "Minimum non-plated slot finished width in nanometers; 0 disables the check",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_non_plated_slot_width_nm",
                required: false,
                summary: "Maximum non-plated slot finished width in nanometers; defaults to 100000000 nm",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "hole_spacing",
                required: false,
                summary: "Optional drill-spacing minimums hole_to_hole_nm and hole_to_copper_nm; an omitted field is unset, and drills that overlap or touch are reported either way. Omit the parameter to keep the saved ones",
                kind: ParamKind::HoleSpacing,
            },
            Param {
                name: "solder_mask",
                required: false,
                summary: "Optional solder-mask minimum min_mask_sliver_nm; an omitted field is unchecked. Omit the parameter to keep the saved one",
                kind: ParamKind::SolderMask,
            },
            Param {
                name: "parallel_runs",
                required: false,
                summary: "Optional limits on how long two nets may run side by side closer than a gap: two net-class UUIDs (null for any net), same or neighboring copper layers, gap_nm and length_nm. Omit the parameter to keep the saved ones; an empty list removes them",
                kind: ParamKind::ParallelRuns,
            },
        ],
    },
    Command {
        id: directives::SET,
        title: "Set Schematic Directives",
        summary: "Replace schematic routing requests. Pass the complete list, or an empty list to clear it. Requests are not verified board rules.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "project", kind: ParamKind::DirectiveProject, required: true, summary: "Project UUID from inspection" },
            Param {
                name: "directives",
                kind: ParamKind::SchematicDirectives,
                required: true,
                summary: "Requests with stable UUIDs; retain topology_changed until reviewed",
            },
        ],
    },
    Command {
        id: design_rules::CREATE,
        title: "Create Design Rule",
        summary: "Add a scoped project design rule. Assigns a fresh stable UUID in one undo step.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "definition",
                kind: ParamKind::DesignRuleDraft,
                required: true,
                summary: "Name, kind, scope, integer-nanometre value, priority, and live/full enabling",
            },
        ],
    },
    Command {
        id: design_rules::UPDATE,
        title: "Update Design Rule",
        summary: "Replace a design rule's authored fields. Keeps its UUID and increases its revision only on change.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "rule", kind: ParamKind::DesignRuleId, required: true, summary: "Stable rule UUID from inspection" },
            Param { name: "definition", kind: ParamKind::DesignRuleDraft, required: true, summary: "Complete replacement fields" },
        ],
    },
    Command {
        id: design_rules::REMOVE,
        title: "Remove Design Rule",
        summary: "Remove a project design rule. Undo restores it in one step.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "rule", kind: ParamKind::DesignRuleId, required: true, summary: "Stable rule UUID from inspection" },
        ],
    },
    Command {
        id: design_rules::KINDS,
        title: "List Rule Kinds",
        summary: "List rule kinds and their owners. Describes authoring support without evaluating a design.",
        params: &[],
    },
    Command {
        id: design_rules::INSPECT,
        title: "Inspect Scoped Rules",
        summary: "List rules or resolve the winner, level, contributors and conflicts. Supply a copper layer for current-based minimum width.",
        params: &[Param {
            name: "resolve",
            kind: ParamKind::DesignRuleQuery,
            required: false,
            summary: "Board UUID, optional persistent net UUID, kind and live/full mode",
        }],
    },
    Command {
        id: rule_set::EXPORT,
        title: "Export Rule Set",
        summary: "Return board limits, net classes and scoped rules as pcbcraft-rule-set/1 (/2 with drill or slot limits, /3 with net scopes). Net scopes retain persistent IDs. Leaves out class memberships. Edits nothing.",
        params: &[
            BOARD,
            Param { name: "name", required: false, summary: "Name of the rule set; the project's name when omitted", kind: ParamKind::Text },
        ],
    },
    Command {
        id: rule_set::EXPORT_TEMPLATE,
        title: "Export Rule Template",
        summary: "Export a rule template without object names or IDs. Returns pcbcraft-rule-template/1 with local slots for board, class and net references. Edits nothing.",
        params: &[BOARD],
    },
    Command {
        id: rule_set::PREVIEW,
        title: "Preview Rule Set Import",
        summary: "Compare a rule set with a board and its project without editing. Returns what each ID in the document maps to, every added, changed, removed or kept value, the references without a match, and the acceptance digest rules.import_set needs.",
        params: &[BOARD, RULE_SET, RULE_SET_REMOVE_MISSING, RULE_SET_APPLY_LOOSER],
    },
    Command {
        id: rule_set::IMPORT,
        title: "Import Rule Set",
        summary: "Apply a previewed rule set in one undo step. Give the preview's document, options and acceptance digest. Limits of the board, and of classes and scoped rules the project already has, are kept where the document would loosen them, unless apply_looser_limits is on.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            RULE_SET,
            RULE_SET_REMOVE_MISSING,
            RULE_SET_APPLY_LOOSER,
            Param { name: "acceptance", required: true, summary: "Acceptance digest from the preview", kind: ParamKind::LibraryDigest },
        ],
    },
    Command {
        id: rule_set::DIFF,
        title: "Diff Rule Sets",
        summary: "Compare two rule-set documents without opening a project. Lists each added, changed or removed board rule section, net class and scoped design rule once, with field-level differences and ID mapping.",
        params: &[
            Param { required: true, name: "before", summary: "The baseline pcbcraft-rule-set/1, /2 or /3 document", kind: ParamKind::RuleSet },
            Param { required: true, name: "after", summary: "The comparison pcbcraft-rule-set/1, /2 or /3 document", kind: ParamKind::RuleSet },
        ],
    },
    Command {
        id: rule_set::EXPORT_CSV,
        title: "Export Rules CSV",
        summary: "Export board rules, classes, and memberships as CSV. Returns a versioned pcbcraft-rules-csv/1 text with board limits, net classes, scoped rules and active class memberships. Edits nothing.",
        params: &[
            BOARD,
            Param { name: "name", required: false, summary: "Name of the rule set; the project's name when omitted", kind: ParamKind::Text },
        ],
    },
    Command {
        id: rule_set::PREVIEW_CSV,
        title: "Preview Rules CSV Import",
        summary: "Preview importing rules and class memberships from CSV. Compares pcbcraft-rules-csv/1 text with the open board and project without editing, reporting differences, unresolved references and the acceptance digest.",
        params: &[BOARD, RULE_CSV, RULE_SET_REMOVE_MISSING, RULE_SET_APPLY_LOOSER],
    },
    Command {
        id: rule_set::IMPORT_CSV,
        title: "Import Rules CSV",
        summary: "Apply a previewed rules CSV import in one undo step. Give the preview's csv, options and acceptance digest. Tighter existing limits and limiting class memberships are kept unless apply_looser_limits is on.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            RULE_CSV,
            RULE_SET_REMOVE_MISSING,
            RULE_SET_APPLY_LOOSER,
            Param { name: "acceptance", required: true, summary: "Acceptance digest from the CSV preview", kind: ParamKind::LibraryDigest },
        ],
    },
    Command {
        id: SET_PLACEMENT_ORIGIN,
        title: "Set Placement Origin",
        summary: "Set the origin fabrication and placement outputs measure from, in one undo step; null restores board zero. Outputs are written with Y up.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "origin",
                required: true,
                summary: "{\"kind\":\"board_zero\"}, {\"kind\":\"outline_lower_left\"} or {\"kind\":\"point\",\"x_nm\":..,\"y_nm\":..} in board coordinates, or null",
                kind: ParamKind::PlacementOrigin,
            },
        ],
    },
    Command {
        id: SET_OUTPUT_RECIPE,
        title: "Set Output Recipe",
        summary: "Save or remove the addressed board output recipe in one undo step. Does not generate files.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "recipe", required: true, summary: "Stable recipe UUID; a new UUID creates a recipe", kind: ParamKind::OutputRecipeId },
            Param {
                name: "content",
                required: true,
                summary: "Complete recipe configuration, or null to remove it",
                kind: ParamKind::OutputRecipeContent,
            },
        ],
    },
    Command {
        id: SET_ASSEMBLY_PROFILE,
        title: "Set Assembly Profile",
        summary: "Pin immutable assembly output profile content in the project, or retire a profile without breaking board adoptions.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "profile", required: false, summary: "Profile UUID; omit to create an identity", kind: ParamKind::AssemblyProfileId },
            Param {
                name: "content",
                required: true,
                summary: "Immutable content with revision, name, provenance, optional vendor, bottom_side and corrections; null to retire",
                kind: ParamKind::AssemblyProfile,
            },
        ],
    },
    Command {
        id: PREVIEW_ASSEMBLY_PROFILE,
        title: "Preview Assembly Profile Adoption",
        summary: "Review changed corrections and placement values before adopting a pinned revision; read-only.",
        params: &[
            Param { required: true, ..BOARD },
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "profile", required: true, summary: "Profile UUID", kind: ParamKind::AssemblyProfileId },
            Param {
                name: "revision",
                required: true,
                summary: "Pinned content revision, or null to clear the adoption",
                kind: ParamKind::AssemblyProfileRevision,
            },
        ],
    },
    Command {
        id: ADOPT_ASSEMBLY_PROFILE,
        title: "Adopt Assembly Profile",
        summary: "Atomically accept a preview against the same project revision; only the addressed board changes.",
        params: &[
            Param { required: true, ..BOARD },
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "profile", required: true, summary: "Profile UUID", kind: ParamKind::AssemblyProfileId },
            Param {
                name: "revision",
                required: true,
                summary: "Pinned content revision, or null to clear the adoption",
                kind: ParamKind::AssemblyProfileRevision,
            },
            Param { name: "acceptance", required: true, summary: "Acceptance digest from the preview", kind: ParamKind::LibraryDigest },
        ],
    },
    Command {
        id: board::replication::MATCH_BLOCK_TARGETS,
        title: "Match Block Targets",
        summary: "Find other copies of a source block of placed footprints by accepted parts and connectivity, without editing. Each target grows from one anchored group and lists its decided part pairs, any remaining source parts (unconnected or tied only by shared nets) as undecided, and pairs the connectivity could exchange.",
        params: &[
            BOARD,
            Param {
                required: true,
                name: "footprints",
                summary: "Unique placed footprint IDs of the source block, at most 256",
                kind: ParamKind::BlockFootprintIds,
            },
        ],
    },
    Command {
        id: COPY_BLOCK_LAYOUT,
        title: "Copy Block Layout",
        summary: "Place and route matching blocks like a laid-out source block, in one undo step. pcb.match_block_targets finds the part pairs. Each block is arranged round the counterpart of the anchor part, where that stands or at a given position and rotation. Copper is copied only on nets that correspond. Returns block_layout with moved parts, copied, skipped and detached copper, and clearance findings; refuses parts that differ and copper that would join two nets. dry_run changes nothing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "items",
                required: true,
                summary: "The source block: placed footprints with the tracks, vias and arcs to copy; no zones or drawings",
                kind: ParamKind::BlockLayoutItems,
            },
            Param {
                name: "targets",
                required: true,
                summary: "One entry per block: parts pairs each source footprint with its counterpart. Optional at places the anchor's counterpart, and rotation turns the block counterclockwise against the source; without them the block is arranged round that part as it stands",
                kind: ParamKind::BlockLayoutTargets,
            },
            Param {
                name: "anchor",
                required: false,
                summary: "Source footprint the blocks are arranged round; omitted uses the one with the most pads that every target pairs",
                kind: ParamKind::FootprintId,
            },
            Param {
                name: "replace_routing",
                required: false,
                summary: "First delete copper on nets that only the target's own parts use; default false keeps it",
                kind: ParamKind::Flag,
            },
            MOVE_DRY_RUN,
        ],
    },
    Command {
        id: board::class_rules::ROUTE_RULES,
        title: "Inspect Routing Rules",
        summary: "Inspect scoped net-class routing defaults, hard limits, origins and conflicts at a current copper contact.",
        params: &[
            BOARD,
            Param { name: "at", required: true, summary: "Current copper contact point in integer nanometres", kind: ParamKind::Point },
            Param { name: "layer", required: false, summary: "Copper layer UUID; omit for a through-via contact", kind: ParamKind::DrawingId },
        ],
    },
    Command {
        id: board::connectivity_selection::RESOLVE,
        title: "Resolve Board Connectivity",
        summary: "List connected pads and copper on a board. Pad and routed targets resolve one connected island including ready pours, unsplit zones resolve their component (split zones are refused), and net targets resolve the whole net without changing the project or view selection.",
        params: &[
            BOARD,
            Param { required: false, ..EXPECTED_REVISION },
            Param { name: "target", required: true, summary: "Board pad, copper UUID or net membership", kind: ParamKind::ConnectivityTarget },
        ],
    },
    Command {
        id: board::preroute::PREROUTE_CHECK,
        title: "Pre-Route Check",
        summary: "Report pre-route obstacles without editing the board. Check for local pad enclosures, missing outline and optional grid offsets. Counts cover all findings; at most 1000 are listed.",
        params: &[
            BOARD,
            Param {
                name: "expected_revision",
                required: false,
                summary: "Optional revision guard verified against the current session",
                kind: ParamKind::Revision,
            },
            Param {
                name: "grid_nm",
                required: false,
                summary: "Optional positive routing grid in nanometers for pad.off_grid checks",
                kind: ParamKind::CopperGap,
            },
        ],
    },
    Command {
        id: board::via_nets::INSPECT_VIA_CONTACTS,
        title: "Inspect Physical Via Contacts",
        summary: "Report pad contact for selected vias using copper clipped to the Board Outline and the current Ready zone fill, without editing or refilling.",
        params: &[
            BOARD,
            Param { required: false, ..EXPECTED_REVISION },
            Param { name: "vias", required: true, summary: "Unique via UUIDs from board inspection", kind: ParamKind::TrackIds },
        ],
    },
    Command {
        id: board::region::INSPECT_REGION,
        title: "Inspect Board Region",
        summary: "List a board's footprints, pads, tracks, arcs, vias and zones meeting a rectangle, with IDs, nets and geometry. Replies are paged by records and bytes; a continuation names the revision it belongs to.",
        params: &[
            BOARD,
            Param {
                name: "bounds",
                required: true,
                summary: "Region rectangle {min, max} in integer nanometres, edges included",
                kind: ParamKind::RegionBounds,
            },
            Param {
                name: "layer",
                required: false,
                summary: "Copper layer UUID; omit for every layer (vias span every layer)",
                kind: ParamKind::DrawingId,
            },
            Param { name: "kinds", required: false, summary: "Object kinds to list; omit for all", kind: ParamKind::RegionKinds },
            Param {
                name: "offset",
                required: false,
                summary: "First record of the page, from a previous page's next.offset; default 0",
                kind: ParamKind::PageOffset,
            },
            Param { name: "limit", required: false, summary: "Most records in the page, default 200", kind: ParamKind::PageLimit },
            Param {
                name: "max_bytes",
                required: false,
                summary: "Most serialized record bytes in the page, default 32000",
                kind: ParamKind::PageBytes,
            },
            Param {
                name: "expected_revision",
                required: false,
                summary: "Revision of the page being continued; required with a nonzero offset",
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: board::matching_objects::FIND_MATCHING,
        title: "Find Matching Objects",
        summary: "List the board objects that share chosen properties with one track, arc, via or footprint, with how many are locked. Omit properties to list the object's own.",
        params: &[
            BOARD,
            Param {
                name: "object",
                required: true,
                summary: "Track, arc or via UUID, or placed footprint ID, to compare with",
                kind: ParamKind::MatchObject,
            },
            Param {
                name: "properties",
                required: false,
                summary: "Properties every result shares with the object; all of them must match",
                kind: ParamKind::MatchProperties,
            },
            Param {
                name: "within",
                required: false,
                summary: "Only search these physical objects; omit for the whole board",
                kind: ParamKind::BoardSelection,
            },
        ],
    },
    Command {
        id: board::bus_selection::RESOLVE_BUS,
        title: "Resolve Bus Connections",
        summary: "Resolve a schematic bus to its board connections and pads. Uses bus name or label ID and preserves written bus order; edits nothing.",
        params: &[
            BOARD,
            Param {
                name: "bus",
                required: true,
                summary: "Bus selector: {\"name\", \"sheet\"?} or {\"sheet\", \"label\"}",
                kind: ParamKind::BusSelectionTarget,
            },
            Param {
                name: "expected_revision",
                required: false,
                summary: "Optional revision to guard against stale reads",
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: board::power::TRACK_CAPACITY,
        title: "Analyze Track Capacity",
        summary: "Check a net's routed tracks against a target current. Uses IPC-2221 by default or a user-supplied IPC-2152 chart at the allowed temperature rise. Edits nothing. Vias, pads and zones are not checked and unknown copper thickness stays unknown.",
        params: &[
            BOARD,
            Param {
                name: "target",
                required: true,
                summary: "A scoped net target of this board, persistent or derived",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "current", required: true, summary: "Requested current the net's tracks must carry", kind: ParamKind::CurrentAmpere },
            Param {
                name: "method",
                required: false,
                summary: "Default ipc2221_v1 or ipc2152_v1 with parsed JSON chart_file contents (positive canonical decimal strings for A and K)",
                kind: ParamKind::CapacityMethod,
            },
            Param {
                name: "temperature_rise",
                required: true,
                summary: "Allowed temperature rise for the capacity method",
                kind: ParamKind::TemperatureKelvin,
            },
        ],
    },
    Command {
        id: board::power::CURRENT_NECKS,
        title: "Analyze Current Necks",
        summary: "Report routed copper narrower than authored current needs. Checks straight tracks, arcs, entered pads and filled zones against the IPC-2221A width each net's authored current and temperature rise require. Net intent wins over class intent; conflicts, split nets, unavailable fill and unknown copper thickness are statuses, never passes. Edits nothing. Vias are not checked, and the estimate does not establish ampacity.",
        params: &[BOARD],
    },
    Command {
        id: board::power::VOLTAGE_DROP_CONTEXT,
        title: "Inspect Voltage Drop Context",
        summary: "Resolve one straight track to its scoped net and up to 512 distinct physical pad candidates, without inferring roles. Refuses competing net intent, placed net ties, resolved pad regions and authored zones on that net; does not check pad reachability or solve a voltage drop.",
        params: &[
            Param { required: true, summary: "Explicit physical board UUID from inspection", ..BOARD },
            Param { name: "track", required: true, summary: "Existing straight track UUID on that board", kind: ParamKind::TrackId },
        ],
    },
    Command {
        id: board::power::VOLTAGE_DROP,
        title: "Analyze Voltage Drop",
        summary: "Report DC voltage drop from a source pad to load pads and a via current table for layer transitions. Solves trees and parallel via arrays with true straight and arc track lengths and via barrels bounded by the published plating range, flagging vias over their barrel current limit. Edits nothing. Unknown inputs, copper loops without via barrels and zone crossings are explicit statuses with reasons.",
        params: &[
            BOARD,
            Param {
                name: "target",
                required: true,
                summary: "A scoped net target of this board, persistent or derived",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "source", required: true, summary: "Pad the current enters the net through", kind: ParamKind::PadAddress },
            Param { name: "loads", required: true, summary: "Load pads with the currents they draw", kind: ParamKind::DropLoads },
            Param {
                name: "temperature_rise",
                required: true,
                summary: "Allowed rise that scales copper resistivity",
                kind: ParamKind::TemperatureKelvin,
            },
            Param {
                name: "source_voltage",
                required: false,
                summary: "DC source voltage in volts; overrides the net's authored DC working voltage",
                kind: ParamKind::DropLimitVolt,
            },
            Param {
                name: "max_drop",
                required: false,
                summary: "Drop limit in volts; findings name optimistic-bound exceedances",
                kind: ParamKind::DropLimitVolt,
            },
        ],
    },
    Command {
        id: board::route_quality::ROUTE_QUALITY,
        title: "Route Quality Report",
        summary: "Report route quality for each net without editing. Includes detour ratio against the pads' minimum spanning distance, closed loops, acute and non-45° corners, dangling ends, single-layer vias, and via pairs that hop to another layer and back. Findings name the track, arc or via IDs and a location. Filter by net or region; findings and net rows are bounded by limit.",
        params: &[
            BOARD,
            Param {
                name: "target",
                required: false,
                summary: "Report only this scoped net target of the board, persistent or derived; omitted reports every routed net",
                kind: ParamKind::ClassTarget,
            },
            Param {
                name: "region",
                required: false,
                summary: "Keep only findings whose location lies in this box; net rows are not filtered",
                kind: ParamKind::FillRegion,
            },
            Param {
                name: "limit",
                required: false,
                summary: "The most findings and net rows to list, 1–500 (default 100); totals and omitted counts are always reported",
                kind: ParamKind::RouteQualityLimit,
            },
        ],
    },
    Command {
        id: board::placement_forces::PLACEMENT_FORCES,
        title: "Placement Forces",
        summary: "Suggest where to move each footprint without editing. For each placed footprint with connections to other parts, the move that makes their total straight length shortest with rotation and side unchanged, its target origin, and the total length before and after, longest move first. Ignores courtyards and other parts.",
        params: &[
            BOARD,
            Param {
                name: "footprints",
                required: false,
                summary: "Only these placed footprints; omit for every footprint on the board",
                kind: ParamKind::FootprintIds,
            },
            Param {
                name: "limit",
                required: false,
                summary: "Most footprints to list, 1 to 1000; default 20",
                kind: ParamKind::PlacementReportLimit,
            },
        ],
    },
    Command {
        id: board::placement_report::PLACEMENT_REPORT,
        title: "Placement Report",
        summary: "Report ratsnest length and crossings without editing. Includes total airwire length and count, crossings overall and per net pair, lengths per net, net class and footprint, the longest airwires with their pads, and the distance from each capacitor pad on a supply net to the nearest same-net pad of each IC, for comparing placements before routing.",
        params: &[
            BOARD,
            Param {
                name: "footprints",
                required: false,
                summary: "Only airwires with an end on these placed footprints; omit for the whole board",
                kind: ParamKind::FootprintIds,
            },
            Param { name: "limit", required: false, summary: "Rows per ranked list, 1 to 1000; default 20", kind: ParamKind::PlacementReportLimit },
        ],
    },
    Command {
        id: board::statistics::STATISTICS,
        title: "Board Statistics",
        summary: "Report the board's numbers for a quote without editing: outline size and area, copper layers and thickness, holes by finished size with slots apart, parts per side, pads, vias, test points, and the smallest track width, drill, annular ring and copper clearance with positions. A figure that cannot be derived gives its reason. With format, also returns the report as a CSV or JSON file.",
        params: &[
            BOARD,
            Param { name: "format", required: false, summary: "Also return the report as a file: csv or json", kind: ParamKind::StatisticsFormat },
        ],
    },
    Command {
        id: board::swap_proposal::PROPOSE_SWAPS,
        title: "Propose Swaps",
        summary: "Propose length-saving pin and gate swaps without editing. Within each placed part's declared swap groups, lists each swap in the order it applies with its terminal pairs, the nets it moves and the length saved, plus totals and the parts, units or pins left out. Routed pins stay unless included.",
        params: &[
            BOARD,
            Param {
                name: "footprints",
                required: false,
                summary: "Only these placed footprints; omit for every placed part with swap groups",
                kind: ParamKind::FootprintIds,
            },
            Param {
                name: "include_routed",
                required: false,
                summary: "Include estimates for routed pins without changing copper; default false",
                kind: ParamKind::Flag,
            },
            Param {
                name: "limit",
                required: false,
                summary: "Proposals and skipped rows to list, 1 to 1000; default 20",
                kind: ParamKind::PlacementReportLimit,
            },
        ],
    },
    Command {
        id: board::mass::BOARD_MASS,
        title: "Board Mass",
        summary: "Estimate the mass of the bare board, the parts and the assembled board in mg, without editing, for Base or one assembly variant. The bare board is the laminate and the copper on each layer. A part's mass is its component field named Mass, such as 12 mg or 0.5 g. Parts without one are listed in missing, and complete is false then. Solder and coating are left out.",
        params: &[
            BOARD,
            Param {
                name: "variant",
                required: false,
                summary: "Assembly variant UUID from project.inspect_variants; absent or null estimates Base",
                kind: ParamKind::VariantSelection,
            },
            Param {
                name: "laminate_density_kg_m3",
                required: false,
                summary: "Density of the laminate in kg/m³; default 1850, common for glass-epoxy",
                kind: ParamKind::LaminateDensity,
            },
        ],
    },
    Command {
        id: board::route_length::MEASURE_ROUTES,
        title: "Measure Routes",
        summary: "Measure a net's routed length without editing. Includes total and per-layer length, track, arc and via counts, and via barrel lengths per layer pair from the stackup. With from and to pads, also the routed path between them with its layers, vias and stubs. Parallel routes and zone-joined copper are ambiguous, unrouted pads not_connected. With a saved differential pair, also the pair's skew (positive minus negative) and each bend both conductors take together, with its inner and outer length and the skew it adds; bends that cannot be paired in order are unmatched with a reason.",
        params: &[
            BOARD,
            Param {
                name: "target",
                required: false,
                summary: "A scoped net target of this board, persistent or derived; required unless pair is given, which defaults it to the pair's positive net, or its negative net when only that one resolves",
                kind: ParamKind::ClassTarget,
            },
            Param { name: "from", required: false, summary: "Pad the measured path starts at; give with to", kind: ParamKind::PadAddress },
            Param { name: "to", required: false, summary: "Pad the measured path ends at; give with from", kind: ParamKind::PadAddress },
            Param {
                name: "pair",
                required: false,
                summary: "UUID of a saved differential pair from net inspection; adds the skew its bends add",
                kind: ParamKind::PairId,
            },
        ],
    },
    Command {
        id: board::route_length::MEASURE_SIGNAL_PATH,
        title: "Measure Signal Path",
        summary: "Report the routed length of one pad-to-pad signal path through series parts, without editing. The path crosses two-terminal series parts on different nets; the reply gives each net's segment with its layers, vias and stubs, each series part's pad-centre span, and the total. Without through, the only shortest chain of two-pad parts is used. Ambiguous, branching or unrouted paths are statuses with reasons naming the segment.",
        params: &[
            BOARD,
            Param { name: "from", required: true, summary: "Pad the signal path starts at", kind: ParamKind::PadAddress },
            Param { name: "to", required: true, summary: "Pad the signal path ends at, usually on another net", kind: ParamKind::PadAddress },
            Param {
                name: "through",
                required: false,
                summary: "Placed footprint IDs of the two-pad series parts the path crosses, in any order; omit to find them",
                kind: ParamKind::FootprintIds,
            },
        ],
    },
    Command {
        id: board::impedance::ESTIMATE_IMPEDANCE,
        title: "Estimate Impedance",
        summary: "Estimate one outer-layer trace's characteristic impedance, effective Dk and delay per millimetre, bare or under solder mask, with the closed-form Hammerstad-Jensen method. Width and layer come from a track or from side and width_nm; substrate height, Dk and copper thickness from the stackup unless overridden; the cover from the request or the stackup mask by a stated rule. Edits nothing. Inner layers and sections outside the validated scope are unsupported, unknown inputs missing_input, each with reasons and no impedance. With a target band and an explicit error bound it reports keep, change or too_close_to_call while every tolerance corner stays in scope.",
        params: &[
            BOARD,
            Param {
                name: "track",
                required: false,
                summary: "Straight track whose layer and width are estimated; omit to give side and width_nm",
                kind: ParamKind::TrackId,
            },
            Param {
                name: "side",
                required: false,
                summary: "Outer copper side of the trace; give with width_nm instead of track",
                kind: ParamKind::BoardSide,
            },
            Param { name: "width_nm", required: false, summary: "Trace width; give with side instead of track", kind: ParamKind::TrackWidth },
            Param {
                name: "section",
                required: false,
                summary: "Exact overrides of the stackup's substrate height, substrate Dk or finished copper thickness",
                kind: ParamKind::ImpedanceSection,
            },
            Param {
                name: "cover",
                required: false,
                summary: "Planar cover over the copper, or none for an uncoated trace; omit to use the stackup solder mask",
                kind: ParamKind::ImpedanceCover,
            },
            Param { name: "target", required: false, summary: "Requested impedance band in milliohms", kind: ParamKind::ImpedanceTarget },
            Param {
                name: "error_bound_millionths",
                required: false,
                summary: "Relative model error the caller accepts, in millionths; required for a band decision",
                kind: ParamKind::ImpedanceErrorBound,
            },
        ],
    },
    Command {
        id: board::impedance::SOLVE_ROUTED_NET,
        title: "Solve Routed Net Impedance",
        summary: "Estimate per-segment impedance along one routed net. Groups straight and circular-arc tracks by copper layer and width, then delegates each group to the shared closed-form microstrip (outer layers) or stripline (inner layers with bracketing reference planes) solver. Nearest copper separation on each layer is reported strictly as geometry only, separating identified other-net copper from unknown and conflicting copper. Edits nothing and never marks results field-solved or qualified.",
        params: &[
            BOARD,
            Param {
                name: "target",
                required: true,
                summary: "A scoped net target of this board, persistent or derived",
                kind: ParamKind::ClassTarget,
            },
            Param {
                name: "mode",
                required: false,
                summary: "Evaluation mode; defaults to single (single-ended per-segment solve)",
                kind: ParamKind::RoutedImpedanceMode,
            },
            Param {
                name: "selector",
                required: false,
                summary: "Select a dielectric report for inner-layer stripline stackup Dk",
                kind: ParamKind::ImpedanceSelector,
            },
            Param {
                name: "cover",
                required: false,
                summary: "Planar cover over outer-layer copper, or none for uncoated traces; omit to use the stackup solder mask",
                kind: ParamKind::ImpedanceCover,
            },
            Param {
                name: "profile",
                required: false,
                summary: "Optional board-local reference profile UUID selecting above/below reference layers per signal layer",
                kind: ParamKind::ReferenceProfileId,
            },
            Param {
                name: "search_nm",
                required: false,
                summary: "Search radius in integer nanometres (1 to 100000000, default 1000000) for geometry-only nearest other-net copper distance",
                kind: ParamKind::RoutedCouplingSearch,
            },
            Param {
                name: "offset",
                required: false,
                summary: "First group index in canonical layer/width order to return, from a previous page's next_offset; default 0",
                kind: ParamKind::PageOffset,
            },
            Param {
                name: "limit",
                required: false,
                summary: "Most segment groups to return per page (1 to 200, default 100); pages also stop before the 12 MiB reply budget",
                kind: ParamKind::RoutedGroupLimit,
            },
        ],
    },
    Command {
        id: board::route::PLAN_ROUTE,
        title: "Plan Route",
        summary: "Plan one route on a copper layer with effective width, clearance and board-edge rules. To commit a fresh reached plan, submit the full route including any fixed prefix and layer changes, replacements, via_moves, merge_same_net and expected_revision to pcb.add_tracks.",
        params: &[
            BOARD,
            Param {
                name: "from",
                required: true,
                summary: "Route head in integer nanometres; copper it touches lends the route its net",
                kind: ParamKind::Point,
            },
            Param { name: "to", required: true, summary: "Target point in integer nanometres", kind: ParamKind::Point },
            Param { name: "layer", required: true, summary: "Copper layer UUID of the addressed board", kind: ParamKind::DrawingId },
            Param {
                name: "width_nm",
                required: false,
                summary: "Track width; omitted uses the head contact's net-class or board preferred width",
                kind: ParamKind::TrackWidth,
            },
            Param {
                name: "mode",
                required: false,
                summary: "walkaround (default) detours, highlight shows a blocked path at collisions, shove moves eligible tracks, and shove_vias also moves eligible through vias, except a via touching current filled copper of its own net",
                kind: ParamKind::RouteMode,
            },
            Param {
                name: "merge_same_net",
                required: false,
                summary: "Allow displaced tracks to merge with their original net or copper island; defaults to preserving spacing",
                kind: ParamKind::Flag,
            },
            Param {
                name: "fixed",
                required: false,
                summary: "Already fixed gesture copper. List segments in order from the pickup. Fixed vias may appear anywhere in the array.",
                kind: ParamKind::RouteFixed,
            },
            Param {
                name: "replacements",
                required: false,
                summary: "Prior track replacements kept from earlier legs of this gesture (for example after switching routing modes)",
                kind: ParamKind::TrackReplacements,
            },
            Param {
                name: "via_moves",
                required: false,
                summary: "Prior through-via moves kept from earlier legs of this gesture; include their matching endpoint replacements",
                kind: ParamKind::ViaMoves,
            },
            Param { name: "posture", required: false, summary: "diagonal (45°, default) or orthogonal (90°)", kind: ParamKind::RoutePosture },
            Param { name: "flipped", required: false, summary: "Start with the elbow's other leg first", kind: ParamKind::Flag },
            Param {
                name: "previous",
                required: false,
                summary: "The last plan's points for this gesture; kept while still legal, and its side is preferred",
                kind: ParamKind::PreviousRoute,
            },
            Param {
                name: "trace",
                required: false,
                summary: "Trace mode: recorded pointer samples between from and to; builds a 45° mitred guide within one track width of the samples, while obstacle detours can leave that band before rejoining. Walkaround mode and the diagonal posture only; not with previous",
                kind: ParamKind::PreviousRoute,
            },
            Param {
                name: "budget",
                required: false,
                summary: "Maximum planning probes (4,096 by default for walkaround, 65,536 for shove and shove_vias)",
                kind: ParamKind::RouteBudget,
            },
            Param {
                name: "expected_revision",
                required: false,
                summary: "Revision the caller planned against; a different current revision gives a stale outcome",
                kind: ParamKind::Revision,
            },
        ],
    },
    Command {
        id: REFILL_ZONES,
        title: "Pour Copper",
        summary: "Refill authored copper zones around straight and circular tracks. Headless execution returns the completed fill. A live editor may return pending while the worker runs. Refilling preserves native files, dirty state and undo history.",
        params: &[BOARD],
    },
    Command {
        id: UNFILL_ZONES,
        title: "Remove Pours",
        summary: "Remove derived zone copper and connections until the next pour, keeping outlines; native files and undo are unchanged.",
        params: &[BOARD],
    },
    Command {
        id: board::fill::INSPECT_FILL,
        title: "Inspect Zone Fill",
        summary: "Inspect pending, ready, unfilled or unavailable fill for the current board source without starting calculation or editing, including per-zone priority, island count, exact copper coverage percentage and stitching via count. With geometry, a ready result also returns the retained fill boundaries in nanometres, optionally filtered by zone and region and bounded by max_points.",
        params: &[
            BOARD,
            Param {
                name: "geometry",
                required: false,
                summary: "Also return each zone's retained fill boundaries (outer loops and holes, lines and exact arcs) in nanometres; default false",
                kind: ParamKind::Flag,
            },
            Param { name: "zones", required: false, summary: "With geometry, return only these zone UUIDs on the board", kind: ParamKind::ZoneIds },
            Param {
                name: "region",
                required: false,
                summary: "With geometry, return only fill islands whose bounds touch this box; islands are returned whole, not clipped",
                kind: ParamKind::FillRegion,
            },
            Param {
                name: "max_points",
                required: false,
                summary: "With geometry, the most boundary vertices to return, 1–65536 (default 16384); whole islands past the limit are omitted and truncated is true",
                kind: ParamKind::FillPointLimit,
            },
        ],
    },
    Command {
        id: board::reference_check::CHECK,
        title: "Check Reference Copper",
        summary: "Check retained reference copper under one straight track. Optionally checks minimum edge margin and return-via distance without refilling or certifying terminal continuity.",
        params: &[
            Param { required: true, summary: "Physical board UUID from inspection", ..BOARD },
            Param { name: "track", required: true, summary: "Straight track UUID on the addressed board", kind: ParamKind::TrackId },
            Param {
                name: "expected_revision",
                required: true,
                summary: "Revision from inspect_project; encode as an unsigned 64-bit JSON integer token without a fraction or exponent",
                kind: ParamKind::Revision,
            },
            REFERENCE_SIDES,
            Param {
                name: "profile",
                required: false,
                summary: "Board-local reference profile UUID; mutually exclusive with references",
                kind: ParamKind::ReferenceProfileId,
            },
            Param {
                name: "method",
                required: false,
                summary: "Coverage method; zone_fill compares retained zone copper",
                kind: ParamKind::ReferenceCopperMethod,
            },
            Param {
                name: "minimum_edge_margin_nm",
                required: false,
                summary: "Request-local minimum separation from the conductor edge to the united expected-net reference copper boundary",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "maximum_return_via_distance_nm",
                required: false,
                summary: "Request-local maximum center distance to a through return via joining the reference planes at a straight-route layer change",
                kind: ParamKind::RuleLength,
            },
        ],
    },
    Command {
        id: board::plane_zone::APPLY_PLANE_ZONE,
        title: "Apply Reviewed Plane Zone",
        summary: "Create a reviewed ordinary zone in one undo step, without changing the plane default or explicitly pouring copper.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "layer", required: true, summary: "Reviewed copper layer UUID", kind: ParamKind::DrawingId },
            Param {
                name: "net",
                required: false,
                summary: "Active registered net UUID matching the reviewed preview; defaults to the layer's reviewed plane default",
                kind: ParamKind::NetId,
            },
            Param { name: "options", required: false, summary: "Identical zone options to the reviewed preview", kind: ParamKind::ZoneOptions },
            Param {
                name: "pullback_nm",
                required: false,
                summary: "Inward pullback from the Board Outline in integer nanometres (0 to 100000000); defaults to 0",
                kind: ParamKind::OutlinePullback,
            },
            Param {
                name: "tie_to_outline",
                required: false,
                summary: "When true, keep the generated plane tied to the Board Outline so outline edits regenerate it in the same undo step; defaults to false",
                kind: ParamKind::Closed,
            },
            Param {
                name: "acceptance",
                required: true,
                summary: "Exact acceptance digest from pcb.preview_plane_zone",
                kind: ParamKind::LibraryDigest,
            },
        ],
    },
    Command {
        id: board::plane_zone::PREVIEW_PLANE_ZONE,
        title: "Preview Plane Zone",
        summary: "Review an ordinary full-board zone for the selected copper layer's active plane default. Does not publish any edits.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "layer", required: true, summary: "Copper layer UUID for the whole-board zone", kind: ParamKind::DrawingId },
            Param {
                name: "net",
                required: false,
                summary: "Active registered net UUID for the zone; defaults to the layer's reviewed plane default",
                kind: ParamKind::NetId,
            },
            Param {
                name: "options",
                required: false,
                summary: "Complete ordinary zone settings; omitted uses defaults",
                kind: ParamKind::ZoneOptions,
            },
            Param {
                name: "pullback_nm",
                required: false,
                summary: "Inward pullback from the Board Outline in integer nanometres (0 to 100000000); defaults to 0",
                kind: ParamKind::OutlinePullback,
            },
            Param {
                name: "tie_to_outline",
                required: false,
                summary: "When true, preview a plane tied to the Board Outline so outline edits regenerate it in the same undo step; defaults to false",
                kind: ParamKind::Closed,
            },
        ],
    },
    Command {
        id: board::drc::waivers::WAIVE_FINDING,
        title: "Waive Finding",
        summary: "Accept one finding of the design check with a reason, in one undo step. It leaves the counts and is listed under waived. It counts again when it gets worse, its limit changes or one of its objects is gone, and the waiver is then listed under stale_waivers.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "finding",
                required: true,
                summary: "One entry of the violations list of pcb.check_design, unchanged",
                kind: ParamKind::Finding,
            },
            Param { name: "reason", required: true, summary: "Why the finding is accepted, 1 to 500 characters on one line", kind: ParamKind::Text },
            Param {
                name: "replaces",
                required: false,
                summary: "Waiver UUID to remove in the same step, to change its reason or accept its finding again",
                kind: ParamKind::ClassId,
            },
        ],
    },
    Command {
        id: board::drc::waivers::REMOVE_WAIVER,
        title: "Remove Waiver",
        summary: "Remove one waiver in one undo step, so its finding counts again.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "waiver", required: true, summary: "Waiver UUID from the waived or stale_waivers list", kind: ParamKind::ClassId },
        ],
    },
    Command {
        id: board::census::CENSUS,
        title: "Board Census",
        summary: "Count board objects without editing. Reports SHA-256 digests of footprints, tracks, vias, drawings and zones, plus pad counts. Layer counts exclude footprints, net counts exclude footprints and drawings, and lock counts cover footprints, tracks and vias.",
        params: &[BOARD],
    },
    Command {
        id: CHECK_DESIGN,
        title: "Check Design Rules",
        summary: "Check PCB design rules. Checks include clearance, track width, annular ring, optional hole spacing, solder mask slivers and parallel run limits, unrouted connections, outline, and courtyards. Edits nothing; execute returns the report, counting every finding and listing one page of the canonical finding order.",
        params: &[
            BOARD,
            Param {
                name: "severities",
                required: false,
                summary: "Only report these severities; empty means all",
                kind: ParamKind::FindingSeverities,
            },
            Param { name: "kinds", required: false, summary: "Only report these finding kinds; empty means all", kind: ParamKind::FindingKinds },
            Param { name: "nets", required: false, summary: "Only report these exact net names; empty means all", kind: ParamKind::FindingNets },
            Param {
                name: "offset",
                required: false,
                summary: "Findings to skip in the canonical order, 0 to 9000; defaults to 0. Use the report's next_offset to read the next page, or after for findings beyond the offset range",
                kind: ParamKind::FindingOffset,
            },
            Param {
                name: "fabrication_profile",
                required: false,
                summary: "A complete pcbcraft-fabrication-profile/1 document that can raise design minimums for this check only",
                kind: ParamKind::FabricationProfile,
            },
            Param {
                name: "after",
                required: false,
                summary: "The report's next cursor; lists the findings after the last one that report listed. Reads any page with bounded memory; not combined with offset",
                kind: ParamKind::FindingCursor,
            },
            Param { name: "limit", required: false, summary: "Most findings to list, 1 to 1000; defaults to 1000", kind: ParamKind::FindingLimit },
            Param {
                name: "fingerprint",
                required: false,
                summary: "The first page's report fingerprint; the report's stale is then true when the findings changed since, for example after removing or refilling pours, so read again from offset 0",
                kind: ParamKind::FindingFingerprint,
            },
            Param {
                name: "clearance_nm",
                required: false,
                summary: "Request-local clearance; defaults to saved board rules or 200000 nm",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_track_width_nm",
                required: false,
                summary: "Request-local minimum track width; defaults to saved board rules or 150000 nm",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "edge_clearance_nm",
                required: false,
                summary: "Request-local edge clearance; defaults to saved board rules or 300000 nm",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_annular_ring_nm",
                required: false,
                summary: "Request-local minimum annular ring; defaults to saved board rules or 100000 nm",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_via_diameter_nm",
                required: false,
                summary: "Request-local via limit; cannot weaken saved hard limits",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "max_via_diameter_nm",
                required: false,
                summary: "Request-local via limit; cannot weaken saved hard limits",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_via_drill_nm",
                required: false,
                summary: "Request-local via limit; cannot weaken saved hard limits",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "max_via_drill_nm",
                required: false,
                summary: "Request-local via limit; cannot weaken saved hard limits",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_plated_drill_nm",
                required: false,
                summary: "Request-local plated pad drill limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_plated_drill_nm",
                required: false,
                summary: "Request-local plated pad drill limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_plated_slot_width_nm",
                required: false,
                summary: "Request-local plated slot width limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_plated_slot_width_nm",
                required: false,
                summary: "Request-local plated slot width limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_non_plated_drill_nm",
                required: false,
                summary: "Request-local non-plated hole drill limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_non_plated_drill_nm",
                required: false,
                summary: "Request-local non-plated hole drill limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "min_non_plated_slot_width_nm",
                required: false,
                summary: "Request-local non-plated slot width limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMin,
            },
            Param {
                name: "max_non_plated_slot_width_nm",
                required: false,
                summary: "Request-local non-plated slot width limit; cannot weaken saved hard limits",
                kind: ParamKind::HoleDrillMax,
            },
            Param {
                name: "hole_to_hole_nm",
                required: false,
                summary: "Request-local minimum drill edge to drill edge distance; when not given here or saved, only drills that overlap or touch are reported. Cannot weaken a saved value",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "hole_to_copper_nm",
                required: false,
                summary: "Request-local minimum drill edge to other-net copper distance on every copper layer; unchecked unless given here or saved, and cannot weaken a saved value",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "min_mask_sliver_nm",
                required: false,
                summary: "Request-local minimum strip of solder mask between two plotted openings on one face; unchecked unless given here or saved, and cannot weaken a saved value",
                kind: ParamKind::RuleLength,
            },
        ],
    },
    Command {
        id: CHECK_HEIGHTS,
        title: "Check Placement Heights",
        summary: "Compare caller-supplied installed heights with a limit. Missing heights are unknown. Edits nothing; execute returns matching placements.",
        params: &[
            BOARD,
            Param { name: "max_nm", required: true, summary: "Maximum installed height from the mounting face in nm", kind: ParamKind::RuleLength },
            Param {
                name: "heights",
                required: true,
                summary: "Up to 4096 footprint IDs mapped to installed heights in nm",
                kind: ParamKind::InstalledHeights,
            },
            Param { name: "group", required: false, summary: "Part-group UUID from inspection", kind: ParamKind::ClassId },
            Param { name: "area", required: false, summary: "Inclusive rectangle selecting footprint origins", kind: ParamKind::HeightArea },
            Param { name: "side", required: false, summary: "Mounting side", kind: ParamKind::BoardSide },
        ],
    },
    Command {
        id: CHECK_ASSEMBLY,
        title: "Check Assembly Orientation",
        summary: "Warn about each polarized package with no pin 1 or polarity mark and no stated zero orientation. Edits nothing; execute returns the findings.",
        params: &[BOARD],
    },
    Command {
        id: board::drc::capability::CHECK_CAPABILITY,
        title: "Check Against Fabrication Profile",
        summary: "Check the board against the limits of a fabrication profile, without using or changing the board's own rules. Edits nothing; execute returns one result for each limit and the places that go past it. A limit the profile leaves out is reported as not checked.",
        params: &[
            BOARD,
            Param {
                name: "profile",
                required: true,
                summary: "A complete pcbcraft-fabrication-profile/1 document",
                kind: ParamKind::FabricationProfile,
            },
        ],
    },
    Command {
        id: EXPORT_ASSEMBLY,
        title: "Generate BOM and Placement Files",
        summary: "Generate a board's BOM and placement files. They are the per-part BOM, grouped BOM and placement CSV files from one snapshot, for Base or one assembly variant. Every part that belongs on the board and is not excluded from the BOM is listed once in the per-part BOM, placed or not. BOM-only parts attached to a component have their own BOM rows with their quantity, even when the component is excluded from the BOM or the board, and never enter the placement file. Parts the build does not fit (Base do-not-populate, or the variant's choice), with their attached BOM-only parts, are marked DNP and left out of the grouped quantities and placement file. A saved output recipe or placement_columns sets the placement column order and custom titles. Refused while Update PCB has removals, package or pad-map changes to apply, for an unknown variant or one with choices for deleted parts, and when the selected output contains duplicate references. Returns each file's name, text and a placement preview without editing the project; dry_run returns the file names, findings and placement preview without full file text. With format zip, returns instead the ZIP the desktop export saves, with its suggested name, as base64; an archive over 8 MiB is refused.",
        params: &[
            BOARD,
            VARIANT,
            Param {
                name: "configuration",
                required: false,
                summary: "Pass a single-board fabrication configuration without a panel to use its board, selected outline layers and origin for placement coordinates",
                kind: ParamKind::OutputRecipeContent,
            },
            Param {
                name: "assembly_profile",
                required: false,
                summary: "UUID of a profile the board adopts; the placement file uses its adopted revision's corrections, as pcb.preview_assembly_profile shows them; overrides a recipe's assembly_profile when given",
                kind: ParamKind::AssemblyProfileId,
            },
            Param {
                name: "recipe",
                required: false,
                summary: "Optional saved output recipe UUID on the addressed board supplying file_stem, origin, adopted assembly_profile and placement_columns, measured in the frame of its selected outline layers; refused together with configuration",
                kind: ParamKind::OutputRecipeId,
            },
            Param {
                name: "placement_columns",
                required: false,
                summary: "Optional ordered placement CSV columns with custom titles; overrides any recipe placement_columns or defaults to the 8 standard columns",
                kind: ParamKind::PlacementColumns,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "True returns the file list, findings and first rows of the placement CSV preview without full file contents",
                kind: ParamKind::Flag,
            },
            Param {
                name: "format",
                required: false,
                summary: "zip returns the assembly archive as one base64 file instead of the file list",
                kind: ParamKind::ArchiveFormat,
            },
        ],
    },
    Command {
        id: CREATE_VARIANT,
        title: "Create Assembly Variant",
        summary: "Create a named assembly variant. It is one undo step on the project; no board is needed. It starts with no choices, so every part follows Base do-not-populate until project.set_variant_population changes it. Names are 1-80 characters, unique in the project without regard to case, and never Base. A project keeps at most 128 variants.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "A new stable variant UUID chosen by the caller", kind: ParamKind::VariantId },
            Param { name: "name", required: true, summary: "Variant name, used in its export file names", kind: ParamKind::Name },
        ],
    },
    Command {
        id: RENAME_VARIANT,
        title: "Rename Assembly Variant",
        summary: "Rename an assembly variant. It is one undo step; its choices and identity are unchanged.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "Variant UUID from project.inspect_variants", kind: ParamKind::VariantId },
            Param { name: "name", required: true, summary: "New variant name", kind: ParamKind::Name },
        ],
    },
    Command {
        id: SET_VARIANT_POPULATION,
        title: "Set Variant Population",
        summary: "Set which listed parts a variant fits. One undo step: true fits a part, false leaves it off, null clears the choice so the part follows Base do-not-populate again. A choice for a deleted part is kept as stale and can only be cleared. Base do-not-populate, the board and connectivity are not changed.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "Variant UUID from project.inspect_variants", kind: ParamKind::VariantId },
            Param {
                name: "population",
                required: true,
                summary: "Object of component IDs from project inspection to true, false or null",
                kind: ParamKind::VariantPopulation,
            },
        ],
    },
    Command {
        id: SET_VARIANT_OVERRIDES,
        title: "Set Variant Field Overrides",
        summary: "Set or clear field overrides of a variant's parts. The variant lists them in its BOM. A value override also changes the placement file. One undo step: a text replaces value or a component field (a standard field ID or one of the part's custom field IDs) in this variant only; null clears one override, and null for a part clears all of its overrides. value takes the same typed check as a Base edit and is refused with the same error, except that an explicit override is always parsed with the listed part's typed parser (the substitute's, else Base's), even when its text equals the inherited value, which a Base edit keeps unparsed. A request that only clears overrides is applied without checking the rest. reference and footprint cannot be overridden. Overrides win over a substitute's own fields. An override for a deleted part is kept as stale and can only be cleared. Base fields, the board and connectivity are not changed. dry_run checks the edit and returns the variant as it would be, without editing. Save and recovery store overrides with the variant.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "Variant UUID from project.inspect_variants", kind: ParamKind::VariantId },
            Param {
                name: "overrides",
                required: true,
                summary: "Object of component IDs from project inspection to null or an object of field IDs (value, datasheet, description, manufacturer, manufacturer_part_number or a custom field ID) to text or null",
                kind: ParamKind::VariantOverrides,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Check and return the variant as it would be, without editing",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: SET_VARIANT_SUBSTITUTION,
        title: "Set Variant Substitution",
        summary: "Set or clear one part's substitute in a variant. Substitute another orderable part, or clear it with null, in one undo step. The substitute is an exact library part revision with its digest, an optional package and an optional manufacturer record with its manufacturer_digest: a manufacturer alternative of the same library part or another pinned library part. It is accepted only when its package footprint, its terminal functions (each terminal's name and electrical type, and any alternate pin function selected on the Base part, which the substitute must declare with the same type) and its terminal-to-pad map equal those of the Base part and its accepted package (on a board with reviewed updates, the package Update PCB accepted; while a package change awaits Update PCB, every substitute is refused), and its footprint content equals the footprint pinned in the project; otherwise the first mismatch (package, terminal function or pad) is named and nothing changes. The Base part itself (the same library part and manufacturer record) is refused. The substituted row lists the substitute's manufacturer and MPN. A stored value override of the part must fit the part listed after the edit (the substitute, or the Base part when cleared). This is a mapping check only: inspection and the BOM report the substitution as mapping-compatible and its electrical suitability as not verified. The board, routing and connectivity are not changed. dry_run checks the edit and returns the variant as it would be, without editing. Save and recovery store substitutions with the variant and their pinned library records.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "Variant UUID from project.inspect_variants", kind: ParamKind::VariantId },
            Param { name: "component", required: true, summary: "Component ID from project inspection", kind: ParamKind::ComponentId },
            Param {
                name: "substitute",
                required: true,
                summary: "library, definition, definition_revision and definition_digest from library.resolve_part or library.search, with optional package, manufacturer and manufacturer_digest; null clears the substitution",
                kind: ParamKind::VariantSubstitute,
            },
            Param {
                name: "dry_run",
                required: false,
                summary: "Check and return the variant as it would be, without editing",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: DELETE_VARIANT,
        title: "Delete Assembly Variant",
        summary: "Delete an assembly variant. Its choices go with it, in one undo step.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param { name: "variant", required: true, summary: "Variant UUID from project.inspect_variants", kind: ParamKind::VariantId },
        ],
    },
    Command {
        id: part_instances::model_storage::SET_MODEL_STORAGE,
        title: "Set 3D Model Storage",
        summary: "Choose how the project keeps the geometry of its pinned 3D model records, in one undo step. Link (the default) saves only the record; the bytes come from an installed library. Embed also saves the exact bytes once per hash, so the project opens offline with them. Set the project default, a mode for single models (null follows the default), or both. Every model left in Embed must allow redistribution and have bytes matching its record in the project or an installed library folder; otherwise the edit is refused and names each such model, so keep one linked by choosing link for it in the same edit. Records, bindings and alignment never change.",
        params: &[
            Param { required: true, ..EXPECTED_REVISION },
            Param {
                name: "default",
                required: false,
                summary: "Project default for pinned models: link or embed",
                kind: ParamKind::ModelStorageMode,
            },
            Param {
                name: "models",
                required: false,
                summary: "Per-model choices: an exact pinned model record (library, id, revision) and link, embed or null to follow the default",
                kind: ParamKind::ModelStorageChoices,
            },
        ],
    },
    Command {
        id: page_references::SET,
        title: "Set Page References",
        summary: "Show or hide page references beside global labels, hierarchical labels and sheet pins, on screen and in the schematic PDF. A global label lists the pages, with their frame zones, of the labels and power symbols of the same name on other sheets; a hierarchical label and its sheet pin list each other. The text is read from the current sheets and is never stored. One undo step.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "show", required: true, summary: "Show the references; false hides them", kind: ParamKind::Flag },
            Param {
                name: "limit",
                required: false,
                summary: "Most places listed at one label, 1–20; the rest are counted. Default: the current number, or 5",
                kind: ParamKind::PageReferenceLimit,
            },
        ],
    },
    Command {
        id: page_references::LIST,
        title: "List Page References",
        summary: "List the global labels, hierarchical labels and sheet pins whose signal appears on another sheet, with the page and frame zone of each place and a count of those beyond the limit. Works whether or not the references are shown.",
        params: &[Param { required: false, summary: "Only this sheet UUID's labels; default every sheet", ..sheets::SHEET }],
    },
    Command {
        id: INSPECT_VARIANTS,
        title: "Inspect Assembly Variants",
        summary: "List the project's assembly variants. Edits nothing. Each has its ID, name, each choice with the part's current reference (null when the part was deleted) and the stale component IDs that refuse the variant's export.",
        params: &[],
    },
    board::assembly::bom::BOM_COMMAND,
    board::assembly::bom::EXPORT_COMMAND,
    Command {
        id: EXPORT_VARIANT_MATRIX,
        title: "Export Assembly Variant Matrix",
        summary: "Export the assembly variant matrix as CSV. Variants.csv has one row per part the BOM or placement file can list, including owners of attached BOM-only parts (power symbols and other parts excluded from the board without attached BOM-only parts have no row), in natural reference order, and columns for Base and every named assembly variant. Refuses stale variants. Edits nothing.",
        params: &[],
    },
    board::assembly::bom::check::COMMAND,
    board::assembly::bom::compare::COMMAND,
    board::assembly::drawing::COMMAND,
    board::fabrication::drawing::COMMAND,
    schematic_pdf::command::COMMAND,
    easyeda_export::COMMAND,
    Command {
        id: EXPORT_FABRICATION,
        title: "Generate Fabrication Outputs",
        summary: "Generate Gerber and drill files. Uses the supplied configuration, a saved output recipe, or defaults for Gerber X2 and Excellon, and includes any selected Gerber X3 assembly layers. A named variant selects fitted parts for X3 and is recorded in the manifest; silkscreen stays unchanged, and so does paste unless skip_unfitted_paste leaves out the parts the build does not fit. Returns each file's name and text without editing the project. With format zip, returns instead the ZIP the desktop export saves, with its suggested name, as base64; an archive over 8 MiB is refused. In a read-only session, a copper zone fill not yet calculated is poured in memory first, as pcb.check_design does.",
        params: &[
            BOARD,
            Param {
                name: "configuration",
                required: false,
                summary: "Optional output recipe content selecting Gerber layers, drill, assembly layers, filename stem and origin for this run",
                kind: ParamKind::OutputRecipeContent,
            },
            Param {
                name: "variant",
                required: false,
                summary: "Assembly variant UUID from project.inspect_variants; absent or null exports Base",
                kind: ParamKind::VariantSelection,
            },
            Param {
                name: "skip_unfitted_paste",
                required: false,
                summary: "Leave parts the chosen variant, or Base, does not fit out of the paste layers; false by default",
                kind: ParamKind::Flag,
            },
            Param {
                name: "recipe",
                required: false,
                summary: "Optional saved output recipe UUID for a captured run (cannot be combined with configuration)",
                kind: ParamKind::OutputRecipeId,
            },
            Param {
                name: "neutral_net_names",
                required: false,
                summary: "Replace nonempty copper net names with neutral numbers; not supported with a saved recipe",
                kind: ParamKind::Flag,
            },
            Param {
                name: "format",
                required: false,
                summary: "zip returns the fabrication archive as one base64 file instead of the file list",
                kind: ParamKind::ArchiveFormat,
            },
        ],
    },
    Command {
        id: board::fabrication::review::connectivity::CHECK_CONNECTIVITY,
        title: "Check Fabrication Connectivity",
        summary: "Check that a fabrication package connects the pads the schematic nets require, through the board's accepted footprint-to-pad mapping. Contact is read from the package's Gerber copper, board profile and Excellon drill geometry: plated holes join layers, non-plated holes and profile cut-outs remove copper, and X2 pin attributes only identify pads. Returns verdict match, mismatch or incomplete, with opens, shorts, missing pads and why evidence is incomplete (a missing required file, schematic and board out of sync, a panel of several copies, or unsupported geometry). Edits nothing.",
        params: &[
            BOARD,
            Param {
                name: "package",
                required: false,
                summary: "The fabrication ZIP as base64, at most 8 MiB decoded; give this or files",
                kind: ParamKind::FabricationPackage,
            },
            Param {
                name: "files",
                required: false,
                summary: "Fabrication files as pcb.export_fabrication returns them, packed with a fresh manifest; give this or package",
                kind: ParamKind::FabricationFiles,
            },
        ],
    },
    Command {
        id: CHECK_OUTPUT_ORIGINS,
        title: "Check Output Origins",
        summary: "Compare manufacturing output frames. Groups mixed_origins warnings by physical datum with signed offsets in nm. Lists incomplete records as unverified. Edits nothing.",
        params: &[
            BOARD,
            Param {
                name: "package",
                required: false,
                summary: "Manufacturing ZIP as base64, at most 8 MiB decoded, with manifest.json",
                kind: ParamKind::FabricationPackage,
            },
            Param {
                name: "package_name",
                required: false,
                summary: "Display name for package in findings (default \"package\"); requires package",
                kind: ParamKind::OutputOriginPackageName,
            },
            Param {
                name: "recipe",
                required: false,
                summary: "Saved output recipe UUID on the addressed board whose resolved origin is included",
                kind: ParamKind::OutputRecipeId,
            },
            Param {
                name: "outputs",
                required: false,
                summary: "Separately exported outputs, each with name and optional origin {kind, at, units, axes, bottom_side}",
                kind: ParamKind::OutputOriginList,
            },
        ],
    },
    Command {
        id: INSPECT_PAD_OPENINGS,
        title: "Inspect Pad Openings",
        summary: "Inspect a pad's mask and paste openings. Reports provenance, geometry, area and paste coverage for one board side. Edits nothing.",
        params: &[
            BOARD,
            Param { name: "target", required: true, summary: "Placed footprint ID and physical pad number", kind: ParamKind::PadAddress },
            Param { name: "side", required: true, summary: "Physical board side: front or back", kind: ParamKind::BoardSide },
        ],
    },
    Command {
        id: netlist::EXPORT_BOARD_NETLIST,
        title: "Export Board Netlist",
        summary: "Generate the board's accepted components, packages, terminal pads and nets as versioned JSON. Unapplied connectivity changes are reported as findings; reference and value follow the live component. Edits nothing; execute returns the file's name and text and any findings.",
        params: &[
            BOARD,
            Param {
                name: "dry_run",
                required: false,
                summary: "True returns the file name and findings without the file text",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: EXPORT_TEST_POINT_PLOT,
        title: "Plot Test Points",
        summary: "Export marked test points as a vector PDF. One page per populated side, top first and bottom mirrored. Returns a base64 file, sides and point counts; edits nothing.",
        params: &[
            Param { required: true, ..BOARD },
            Param { name: "purpose", required: true, summary: "Assembly or fabrication test", kind: ParamKind::TestPointPurpose },
        ],
    },
    Command {
        id: EXPORT_TEST_POINTS,
        title: "Export Test-Point Report",
        summary: "Export marked test points as CSV and JSON. Includes same-side probe-access checks and staleness metadata; edits nothing.",
        params: &[
            Param { required: true, ..BOARD },
            Param { name: "purpose", required: true, summary: "Assembly or fabrication test", kind: ParamKind::TestPointPurpose },
            Param {
                name: "dry_run",
                required: false,
                summary: "True returns file names, header and findings without file text",
                kind: ParamKind::Flag,
            },
            Param {
                name: "raw_csv",
                required: false,
                summary: "True preserves exact text for interchange; default escapes spreadsheet formulas",
                kind: ParamKind::Flag,
            },
            Param {
                name: "min_probe_spacing_mm",
                required: false,
                summary: "Minimum spacing in mm between probes on the same side (default 1.27)",
                kind: ParamKind::NonNegativeMillimeters,
            },
            Param {
                name: "min_part_gap_mm",
                required: false,
                summary: "Minimum gap in mm from a probe to another same-side part outline (default 0.5)",
                kind: ParamKind::NonNegativeMillimeters,
            },
            Param {
                name: "allow_under_part",
                required: false,
                summary: "True suppresses probe_under_part findings while keeping the under_part column populated (default false)",
                kind: ParamKind::Flag,
            },
            Param {
                name: "max_probes_per_cm2",
                required: false,
                summary: "Optional maximum probe density per square centimeter (default off)",
                kind: ParamKind::PositiveNumber,
            },
            Param {
                name: "density_cell_mm",
                required: false,
                summary: "Square grid cell size in mm used for probe density checks (default 10)",
                kind: ParamKind::PositiveNumber,
            },
        ],
    },
    Command {
        id: board::dxf::EXPORT_DXF,
        title: "Export DXF",
        summary: "Write chosen board layers and the holes as DXF for mechanical CAD, one drawing layer per board layer. Copper, mask and silkscreen are outlines of the joined material; the Board Outline, courtyards and drawing layers are lines. Arcs and holes stay exact. Edits nothing; execute returns each file's name and text. In a read-only session, a copper zone fill not yet calculated is poured in memory first, as pcb.check_design does.",
        params: &[
            BOARD,
            Param {
                name: "layers",
                required: false,
                summary: "Board layers to write; every layer except paste and adhesive when omitted, only the holes when empty",
                kind: ParamKind::DxfLayers,
            },
            Param {
                name: "holes",
                required: false,
                summary: "Write plated and non-plated holes on layers of their own; true when omitted",
                kind: ParamKind::Flag,
            },
            Param { name: "units", required: false, summary: "Drawing unit, mm when omitted", kind: ParamKind::DxfUnits },
            Param {
                name: "origin",
                required: false,
                summary: "The drawing's zero point; the board's placement origin when omitted or null",
                kind: ParamKind::PlacementOrigin,
            },
            Param {
                name: "separate_files",
                required: false,
                summary: "True writes one file per layer and one for the holes instead of a single drawing",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: board::specctra::EXPORT_SPECCTRA_DSN,
        title: "Export Specctra DSN",
        summary: "Generate a Specctra .dsn design of the board for an external autorouter: outline, copper layers, placed footprints with their pads, nets, default rules, net-class rules, and locked tracks and vias as fixed wiring. Content the file leaves out, such as unlocked copper, zones and holes, is listed in findings. Edits nothing; execute returns the file's name and text.",
        params: &[BOARD],
    },
    Command {
        id: board::easyeda_export::EXPORT_EASYEDA_PRO,
        title: "Export EasyEDA Pro board",
        summary: "Generate an EasyEDA Pro .epru row database of the board: outline, copper layers, top-side placed footprints with their pads and pad nets, tracks and vias. Content the file leaves out, such as artwork, zones and stackup thicknesses, is listed in findings; footprints or pads it cannot express exactly refuse the export. Edits nothing; execute returns the file's name and text.",
        params: &[BOARD],
    },
    Command {
        id: board::idf::EXPORT_IDF,
        title: "Export IDF",
        summary: "Generate IDF 3.0 board and library files for mechanical tools, in millimetres from the placement origin: outline with cutouts and thickness, drilled holes, keepouts from footprint rule areas, and each part's placement with side and rotation, outline from its courtyard and height from the courtyard's recorded height band. Parts without a recorded height are listed in findings and left out, never given an invented height. Edits nothing; execute returns both files' names and text.",
        params: &[BOARD],
    },
    Command {
        id: board::fabrication::ipc2581::EXPORT_IPC2581,
        title: "Export IPC-2581",
        summary: "Generate the board as one IPC-2581 revision C XML file: layers, stackup, copper, mask, paste, legend, holes, nets, placements and the bill of materials of Base or one assembly variant. Refused when the Gerber files or the BOM would be. Renamed objects and content the file leaves out are listed in findings. Edits nothing; execute returns the file's name and text.",
        params: &[
            BOARD,
            Param {
                name: "variant",
                required: false,
                summary: "Assembly variant UUID from project.inspect_variants; absent or null exports Base",
                kind: ParamKind::VariantSelection,
            },
        ],
    },
    Command {
        id: SET_TEST_POINT,
        title: "Set Test Point",
        summary: "Mark a placed pad or via on the top, bottom or both faces for one test purpose, or clear it, in one undo step.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "target", required: true, summary: "One placed pad or via on the addressed board", kind: ParamKind::TestPointTarget },
            Param { name: "purpose", required: true, summary: "Assembly or fabrication test", kind: ParamKind::TestPointPurpose },
            Param { name: "sides", required: true, summary: "Top, bottom, both faces, or null to clear", kind: ParamKind::TestPointSides },
        ],
    },
    Command {
        id: CHOOSE_TEST_POINTS,
        title: "Choose Test Points",
        summary: "Mark existing pads and vias as test points so that each net has enough of them, in one undo step. Marks that exist are kept and count on either face. A chosen pad or via is open in the solder mask on the probed side and keeps the given distances. Returns test_points with the added points and, for each net left short, why its pads and vias were refused.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param {
                name: "purpose",
                required: true,
                summary: "assembly probes the assembled board, so parts on the probed side block access; fabrication probes the bare board",
                kind: ParamKind::TestPointPurpose,
            },
            Param { name: "side", required: true, summary: "Board face the probes reach: top or bottom", kind: ParamKind::TestPointFace },
            Param {
                name: "spacing_nm",
                required: true,
                summary: "Smallest center-to-center distance between two test points on the probed side",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "land_nm",
                required: true,
                summary: "Smallest open copper a probe needs: the diameter of a circle round the center of the pad or via",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "part_clearance_nm",
                required: false,
                summary: "Distance from the copper to the courtyards on the probed side, for assembly; default 0 only keeps it out from under parts",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "edge_clearance_nm",
                required: false,
                summary: "Distance from the copper to the board edge; default 0",
                kind: ParamKind::RuleLength,
            },
            Param {
                name: "per_net",
                required: false,
                summary: "Test points wanted on each net, 1 to 100; default 1",
                kind: ParamKind::TestPointCount,
            },
            Param {
                name: "nets",
                required: false,
                summary: "Names of the nets to cover; omitted covers every net with two or more pads",
                kind: ParamKind::TestPointNets,
            },
            Param { name: "dry_run", required: false, summary: "Report the choice without changing the project or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: SET_COPPER_LOCKED,
        title: "Set Copper Lock",
        summary: "Lock or unlock selected tracks and vias atomically. Locked copper stays selectable; edits to geometry, sizes or deletion fail as a whole. Copies preserve locks.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "tracks", required: false, summary: "Unique track UUIDs on the addressed board", kind: ParamKind::TrackIds },
            Param { name: "vias", required: false, summary: "Unique via UUIDs on the addressed board", kind: ParamKind::TrackIds },
            Param { name: "locked", required: true, summary: "True fixes the copper; false unlocks it", kind: ParamKind::Locked },
        ],
    },
    Command {
        id: SET_VIA_STITCH_GROUP,
        title: "Set Via Stitch Group",
        summary: "Put vias into a stitch group or clear them from it. Either change is one undo step, and clear takes the vias out of any group. The group is saved with the vias so it can be removed together; copies leave it behind. Locked vias refuse the change.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            EXPECTED_REVISION,
            Param { name: "vias", required: true, summary: "Unique via UUIDs on the addressed board", kind: ParamKind::TrackIds },
            Param {
                name: "group",
                required: false,
                summary: "Stitch group UUID chosen by the caller; give this or clear",
                kind: ParamKind::StitchGroupId,
            },
            Param {
                name: "clear",
                required: false,
                summary: "True takes the vias out of any stitch group; give this or group",
                kind: ParamKind::Flag,
            },
        ],
    },
    Command {
        id: REMOVE_STITCH_GROUP,
        title: "Remove Stitch Group",
        summary: "Delete every via of one stitch group. The removal is one undo step and leaves other vias, tracks and footprints unchanged. An unknown group is not found; a locked via in the group refuses the whole removal.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            EXPECTED_REVISION,
            Param { name: "group", required: true, summary: "Stitch group UUID from board inspection", kind: ParamKind::StitchGroupId },
        ],
    },
    Command {
        id: STITCH_ZONES,
        title: "Stitch Zone Overlap",
        summary: "Place stitching vias where same-net zones overlap. Places a grid of vias on the zones' net in one stitch group and one undo step. Sites whose via would add a design-check finding are skipped and reported with the rule; the placed count is returned. dry_run reports without editing.",
        params: &[
            Param { required: true, summary: "Board UUID from inspection; required even for a single board", ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "zones",
                required: true,
                summary: "Two or more zone UUIDs of one net on at least two copper layers",
                kind: ParamKind::StitchZones,
            },
            Param { name: "pitch_nm", required: true, summary: "Grid pitch, larger than the via diameter", kind: ParamKind::StitchPitch },
            Param {
                name: "group",
                required: true,
                summary: "Stitch group UUID chosen by the caller; use a fresh UUID for isolated removal with pcb.remove_stitch_group",
                kind: ParamKind::StitchGroupId,
            },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via diameter; defaults to the board's preferred via diameter",
                kind: ParamKind::ViaDiameter,
            },
            Param {
                name: "via_drill_nm",
                required: false,
                summary: "Via drill; defaults to the board's preferred via drill",
                kind: ParamKind::ViaDrill,
            },
            Param { name: "dry_run", required: false, summary: "Report the sites without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: FENCE_ROUTE,
        title: "Fence Route with Vias",
        summary: "Fence a track or differential pair with shielding vias. Places one or two rows at exact offset and pitch in one stitch group and one undo step. Sites whose via would add a design-check finding are skipped and reported with the rule; dry_run reports without editing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param {
                name: "target",
                required: true,
                summary: "Active shielding net (scoped persistent net or current derived anchor) assigned to the fence vias",
                kind: ParamKind::ClassTarget,
            },
            Param {
                name: "tracks",
                required: false,
                summary: "Ordered track/arc UUIDs forming a single routed chain; give this or pair with positive_tracks and negative_tracks",
                kind: ParamKind::FenceTracks,
            },
            Param {
                name: "pair",
                required: false,
                summary: "Active differential pair UUID; give with positive_tracks and negative_tracks instead of tracks",
                kind: ParamKind::PairId,
            },
            Param {
                name: "positive_tracks",
                required: false,
                summary: "Ordered track/arc UUIDs on the differential pair's positive net",
                kind: ParamKind::FenceTracks,
            },
            Param {
                name: "negative_tracks",
                required: false,
                summary: "Ordered track/arc UUIDs on the differential pair's negative net",
                kind: ParamKind::FenceTracks,
            },
            Param {
                name: "offset_nm",
                required: true,
                summary: "Perpendicular distance from the track centerline to each fence via center, in nanometers",
                kind: ParamKind::FenceOffset,
            },
            Param {
                name: "pitch_nm",
                required: true,
                summary: "Via spacing along each fence row, larger than the via diameter",
                kind: ParamKind::StitchPitch,
            },
            Param {
                name: "sides",
                required: false,
                summary: "Which side(s) receive fence rows: both (default), left or right relative to traversal direction",
                kind: ParamKind::FenceSides,
            },
            Param {
                name: "group",
                required: true,
                summary: "Stitch group UUID chosen by the caller for the placed fence vias",
                kind: ParamKind::StitchGroupId,
            },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via diameter; defaults to the board's preferred via diameter",
                kind: ParamKind::ViaDiameter,
            },
            Param {
                name: "via_drill_nm",
                required: false,
                summary: "Via drill; defaults to the board's preferred via drill",
                kind: ParamKind::ViaDrill,
            },
            Param { name: "dry_run", required: false, summary: "Report the sites without changing revision or history", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: DELETE_TRACKS,
        title: "Delete Tracks",
        summary: "Remove addressed track segments and vias, leaving footprints and other copper unchanged. One undo step.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            Param { name: "tracks", required: false, summary: "Unique track segment UUIDs from board inspection", kind: ParamKind::TrackIds },
            Param { name: "vias", required: false, summary: "Unique via UUIDs from board inspection", kind: ParamKind::TrackIds },
        ],
    },
    Command {
        id: UNROUTE_CONNECTION,
        title: "Unroute Connection",
        summary: "Remove the routed arm leaving one pad toward another, keeping other routed pads connected and refusing locked deletions. Execute returns removed IDs and the separated pair; dry_run changes nothing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "from", required: true, summary: "Pad whose routed arm should be removed", kind: ParamKind::PadAddress },
            Param { name: "to", required: true, summary: "Pad on the retained side of the connection", kind: ParamKind::PadAddress },
            Param { name: "dry_run", required: false, summary: "Return the validated deletion without editing the board", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: UNROUTE_PART,
        title: "Unroute Part",
        summary: "Remove routed arms from a footprint's assigned pads. Keeps shared paths, locked copper, and assigned vias; reports removed and kept copper by net and any lock-blocked pads; dry_run changes nothing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "footprint", required: true, summary: "Placed footprint whose pad routes should be removed", kind: ParamKind::FootprintId },
            Param { name: "dry_run", required: false, summary: "Return the validated deletion without editing the board", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: ESCAPE_PADS,
        title: "Escape Signal Pads",
        summary: "Escape selected signal pads in order. Reach a free channel or another routing layer via a through via. Preview with dry_run, then apply at the reviewed revision in one Undo. Returns an exit_layer and endpoint per escape or a refusal reason per blocked pad.",
        params: &[
            Param { required: true, summary: "Required board UUID from inspection", ..BOARD },
            EXPECTED_REVISION,
            Param { name: "pads", required: true, summary: "Signal pads to escape in order", kind: ParamKind::EscapePads },
            Param {
                name: "direction",
                required: false,
                summary: "auto (default: outward, sideways, then outward diagonals), outward, left, right, up (-Y) or down (+Y)",
                kind: ParamKind::FanoutDirection,
            },
            Param {
                name: "max_reach_nm",
                required: false,
                summary: "Pad edge to array edge on the surface, or extra via distance past minimum clearance; 0 to 5000000, default 1000000",
                kind: ParamKind::FanoutReach,
            },
            Param { name: "width_nm", required: false, summary: "Stub width; default from the net class or the board", kind: ParamKind::TrackWidth },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via pad diameter; default from the net class or the board",
                kind: ParamKind::ViaDiameter,
            },
            Param { name: "via_drill_nm", required: false, summary: "Via drill; default from the net class or the board", kind: ParamKind::ViaDrill },
            Param { name: "all_or_nothing", required: false, summary: "Apply nothing if any pad is refused", kind: ParamKind::Flag },
            Param { name: "dry_run", required: false, summary: "Report the planned stubs and vias without editing the board", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: FANOUT_PADS,
        title: "Fan Out Pads",
        summary: "Add a short stub and a through via from each surface pad to its net's inner-layer zone, in one undo step. Candidate spots are tried in a fixed order and checked against copper, footprint rule areas, the board edge and the plane outline. Pads that cannot be fanned out are refused with a reason; the rest are applied unless all_or_nothing is set. Returns via and track IDs per pad; dry_run changes nothing.",
        params: &[
            Param { required: true, ..BOARD },
            EXPECTED_REVISION,
            Param { name: "pads", required: false, summary: "Pads to fan out, in order; give this or footprint", kind: ParamKind::FanoutPads },
            Param {
                name: "footprint",
                required: false,
                summary: "Fan out this footprint's pads whose nets have an inner-layer zone; give this or pads",
                kind: ParamKind::FootprintId,
            },
            Param { name: "nets", required: false, summary: "With footprint, fan out only pads on these net names", kind: ParamKind::FanoutNets },
            Param {
                name: "direction",
                required: false,
                summary: "auto (default: outward, sideways, then outward diagonals), outward, left, right, up (-Y) or down (+Y)",
                kind: ParamKind::FanoutDirection,
            },
            Param {
                name: "max_reach_nm",
                required: false,
                summary: "Farthest extra distance past the minimum gap to try, 0 to 5000000, default 1000000",
                kind: ParamKind::FanoutReach,
            },
            Param { name: "width_nm", required: false, summary: "Stub width; default from the net class or the board", kind: ParamKind::TrackWidth },
            Param {
                name: "via_diameter_nm",
                required: false,
                summary: "Via pad diameter; default from the net class or the board",
                kind: ParamKind::ViaDiameter,
            },
            Param { name: "via_drill_nm", required: false, summary: "Via drill; default from the net class or the board", kind: ParamKind::ViaDrill },
            Param { name: "all_or_nothing", required: false, summary: "Apply nothing if any pad is refused", kind: ParamKind::Flag },
            Param { name: "dry_run", required: false, summary: "Report the planned stubs and vias without editing the board", kind: ParamKind::Flag },
        ],
    },
    Command {
        id: nets::PROMOTE,
        title: "Promote Net",
        summary: "Give a meaningful derived network a persistent UUID without changing connectivity. Existing identities are retained.",
        params: &[
            EXPECTED_REVISION,
            BOARD,
            Param { required: false, ..sheets::SHEET },
            Param {
                name: "anchor",
                kind: ParamKind::NetTarget,
                required: true,
                summary: "Current terminal, net label or hierarchical port in the addressed sheet",
            },
        ],
    },
    Command {
        id: nets::RESOLVE_AMBIGUITY,
        title: "Resolve Net Identity",
        summary: "Assign an ambiguous source UUID to one addressed candidate branch, retiring its provisional ID in one undo step.",
        params: &[
            EXPECTED_REVISION,
            BOARD,
            Param { required: false, ..sheets::SHEET },
            Param { name: "net", kind: ParamKind::NetId, required: true, summary: "Ambiguous source net UUID from inspection" },
            Param { name: "anchor", kind: ParamKind::NetTarget, required: true, summary: "A terminal, label or port on the selected current branch" },
        ],
    },
    Command {
        id: net_classes::CREATE,
        title: "Create Net Class",
        summary: "Create a project-wide dimensional class without assigning nets or allocating a board.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "name", kind: ParamKind::Text, required: true, summary: "Editable class name; identity is an independent UUID" },
            Param {
                name: "rules",
                kind: ParamKind::ClassRules,
                required: true,
                summary: "Sparse dimensional requirements/preferences in integer nanometres",
            },
            Param {
                name: "clearance_to",
                kind: ParamKind::ClassClearances,
                required: false,
                summary: "Minimum clearance in integer nanometres from this class to each named other class; only tightens",
            },
            Param {
                name: "thermal",
                kind: ParamKind::ClassThermal,
                required: false,
                summary: "Sparse zone connection, thermal gap and spoke width for pads of the class's nets",
            },
        ],
    },
    Command {
        id: net_classes::UPDATE,
        title: "Update Net Class",
        summary: "Replace a class name and complete sparse rule set. Optional clearance_to replaces the current entries; omit it to keep them. Preserves the UUID and increments the definition revision only on change.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "class", kind: ParamKind::ClassId, required: true, summary: "Stable class UUID from inspection" },
            Param { name: "name", kind: ParamKind::Text, required: true, summary: "Editable class name" },
            Param {
                name: "rules",
                kind: ParamKind::ClassRules,
                required: true,
                summary: "Complete replacement sparse dimensions; omitted properties have no class opinion",
            },
            Param {
                name: "clearance_to",
                kind: ParamKind::ClassClearances,
                required: false,
                summary: "Complete replacement class-to-class clearances; omitted keeps the current entries",
            },
            Param {
                name: "thermal",
                kind: ParamKind::ClassThermal,
                required: false,
                summary: "Complete replacement sparse thermal settings; omit to keep them, {} clears them",
            },
        ],
    },
    Command {
        id: net_classes::REMOVE,
        title: "Remove Net Class",
        summary: "Remove a project class. Optionally rebind assignments, but first remove references from clearance_to and design rule scopes.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "class", kind: ParamKind::ClassId, required: true, summary: "Stable class UUID from inspection" },
            Param {
                name: "rebind",
                kind: ParamKind::ClassId,
                required: false,
                summary: "Existing replacement class for net assignments and parallel run limits; does not rewrite clearance_to entries",
            },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "List references without removing or rebinding anything" },
        ],
    },
    Command {
        id: net_classes::INSPECT,
        title: "Inspect Net Classes",
        summary: "Read the class catalog without preparing connectivity or changing history.",
        params: &[],
    },
    Command {
        id: net_classes::RESOLVE,
        title: "Resolve Net Class Rules",
        summary: "Intersect explicit classes with built-ins or a board's defaults, returning contributions and conflicts. A second set resolves a symmetric object pair.",
        params: &[
            BOARD,
            Param {
                name: "classes",
                kind: ParamKind::ClassSet,
                required: true,
                summary: "Explicit class UUID set, including an empty set for defaults",
            },
            Param {
                name: "other_classes",
                kind: ParamKind::ClassSet,
                required: false,
                summary: "Second object's explicit class set for symmetric clearance resolution",
            },
        ],
    },
    Command {
        id: nets::CREATE_PAIR,
        title: "Create Differential Pair",
        summary: "Record two distinct persistent nets as an explicitly ordered pair in one undo step.",
        params: &[PAIR_REVISION, PAIR_ID, PAIR_NAME, PAIR_POSITIVE, PAIR_NEGATIVE, PAIR_DRY_RUN],
    },
    Command {
        id: nets::UPDATE_PAIR,
        title: "Edit Differential Pair",
        summary: "Replace a pair's display name and members, keeping its UUID; live endpoint repair or explicit review clears review state.",
        params: &[PAIR_REVISION, PAIR_ID, PAIR_NAME, PAIR_POSITIVE, PAIR_NEGATIVE, PAIR_DRY_RUN, PAIR_REVIEWED],
    },
    Command {
        id: nets::REMOVE_PAIR,
        title: "Remove Differential Pair",
        summary: "Remove one relationship without changing either of its member nets.",
        params: &[PAIR_REVISION, PAIR_ID, PAIR_DRY_RUN],
    },
    Command {
        id: nets::PROPOSE_PAIRS,
        title: "Review Differential Pair Suggestions",
        summary: "Suggest differential pairs from net name suffixes. Lists candidate pairs and skipped nets by literal suffix without changing the project.",
        params: &[
            PAIR_REVISION,
            Param {
                name: "positive_suffix",
                kind: ParamKind::PairSuffix,
                required: false,
                summary: "Custom positive suffix; supply both suffixes to replace the default patterns",
            },
            Param {
                name: "negative_suffix",
                kind: ParamKind::PairSuffix,
                required: false,
                summary: "Custom negative suffix; must not overlap the positive suffix",
            },
        ],
    },
    Command {
        id: nets::intent::SET,
        title: "Set Authored Electrical Intent",
        summary: "Set net or class electrical intent. Replace voltage and, if either sizing key is present, current and rise. Use dry_run to validate without saving.",
        params: &[
            INTENT_VERSION,
            EXPECTED_REVISION,
            INTENT_TARGET,
            Param {
                name: "intent",
                kind: ParamKind::AuthoredIntent,
                required: true,
                summary: "Omitted or null working_voltage clears voltage. Omit both maximum_continuous_current and allowed_temperature_rise to preserve existing sizing and its pending split review. Supplying either key, even null, replaces the pair; omitted or null members are cleared. Historical owners require a complete clear.",
            },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "Validate the same edit without publishing it" },
        ],
    },
    Command {
        id: nets::intent::INSPECT,
        title: "Inspect Authored Electrical Intent",
        summary: "Read net or class electrical intent. Returns authored voltage, current, rise and unverified review status.",
        params: &[INTENT_VERSION, INTENT_TARGET],
    },
    Command {
        id: nets::SET_CLASSES,
        title: "Set Net Classes",
        summary: "Replace a net's class set in one undo step. Edits promote eligible derived targets; previews require a registered net. An empty set removes assignments.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "target",
                kind: ParamKind::ClassTarget,
                required: true,
                summary: "Scoped persistent or revision-derived target from net-registry inspection",
            },
            Param {
                name: "classes",
                kind: ParamKind::ClassSet,
                required: true,
                summary: "Complete set of class UUIDs; origin is retained for unchanged assignments",
            },
            PREVIEW_CLASS_ASSIGNMENT,
        ],
    },
    Command {
        id: nets::SET_CLASSES_BULK,
        title: "Set Net Classes in Bulk",
        summary: "Replace class sets on registered nets in one step. Undoable; one invalid target refuses the whole command.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "targets",
                kind: ParamKind::ClassAssignments,
                required: true,
                summary: "Complete target/classes entries for registered nets",
            },
            PREVIEW_CLASS_ASSIGNMENT,
        ],
    },
    Command {
        id: nets::INSPECT_CLASSES,
        title: "Inspect Net Assignments",
        summary: "Inspect scoped assignments, origin, identity status and dimensional conflicts, without promotion or edits.",
        params: &[Param {
            name: "target",
            kind: ParamKind::ClassTarget,
            required: false,
            summary: "Optional scoped target; omit to list current identities and eligible derived anchors",
        }],
    },
    Command {
        id: nets::SHEET_OVERVIEW,
        title: "Inter-Sheet Net Overview",
        summary: "List nets that connect across sheets. Shows the pages reached and the connection on each: global label, power symbol, hierarchical label, sheet pin or shared part terminal. Edits nothing.",
        params: &[Param {
            name: "sheet",
            kind: ParamKind::SheetId,
            required: false,
            summary: "Optional sheet UUID; list only nets that reach this sheet",
        }],
    },
    Command {
        id: nets::FIND_CLASS_CANDIDATES,
        title: "Find Net Class Candidates",
        summary: "Preview authored net names matching a `*`/`?` pattern. Matches are case-sensitive and return targets and current classes for explicit edits with nets.set_properties. Replies are strictly bounded by `limit` and `max_bytes` across `candidates` then `unregistered`, splitting oversized alias lists with `name_offset` when needed; every continuation names the revision it belongs to.",
        params: &[
            Param {
                name: "pattern",
                kind: ParamKind::GlobPattern,
                required: true,
                summary: "Whole-name pattern of 1–200 characters; `*` matches any run and `?` one character",
            },
            Param {
                name: "offset",
                kind: ParamKind::PageOffset,
                required: false,
                summary: "First matched net of the page across candidates then unregistered, from a previous page's next.offset; default 0",
            },
            Param {
                name: "name_offset",
                kind: ParamKind::PageOffset,
                required: false,
                summary: "First matching name of the net at offset when continuing a split alias list, from next.name_offset; default 0",
            },
            Param {
                name: "limit",
                kind: ParamKind::PageLimit,
                required: false,
                summary: "Most matched entries in the page across candidates and unregistered, default 200",
            },
            Param {
                name: "max_bytes",
                kind: ParamKind::PageBytes,
                required: false,
                summary: "Strict compact JSON byte budget for the reply page, default 32000",
            },
            Param {
                name: "expected_revision",
                kind: ParamKind::Revision,
                required: false,
                summary: "Revision of the page being continued; required with a nonzero offset or name_offset",
            },
        ],
    },
    Command {
        id: nets::SET_APPEARANCE,
        title: "Set Net Appearance",
        summary: "Set one net's schematic wire color and stroke width with stable identity, promotion and revision check in one undo step. Connectivity and PCB rules are unchanged.",
        params: &[
            EXPECTED_REVISION,
            Param {
                name: "target",
                kind: ParamKind::ClassTarget,
                required: true,
                summary: "Scoped persistent or revision-derived target from net inspection",
            },
            APPEARANCE,
        ],
    },
    Command {
        id: nets::SET_PROPERTIES,
        title: "Set Selected Net Properties",
        summary: "Apply the same sparse wire appearance and class membership changes to several nets in one undo step.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "targets", kind: ParamKind::NetPropertyTargets, required: true, summary: "Distinct scoped net targets" },
            Param {
                name: "changes",
                kind: ParamKind::NetPropertyChanges,
                required: true,
                summary: "Appearance and class assignments to change. Omitted fields keep their values on each net.",
            },
        ],
    },
    Command {
        id: nets::INSPECT_APPEARANCE,
        title: "Inspect Net Appearance",
        summary: "Inspect a net's effective schematic drawing override without promoting identities or editing.",
        params: &[Param {
            name: "target",
            kind: ParamKind::ClassTarget,
            required: true,
            summary: "Scoped persistent or revision-derived target from net inspection",
        }],
    },
    Command {
        id: part_groups::CREATE,
        title: "Create Part Group",
        summary: "Create a project-wide part group without assigning part instances or allocating a board.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "name", kind: ParamKind::Text, required: true, summary: "Editable group name; identity is an independent UUID" },
        ],
    },
    Command {
        id: part_groups::UPDATE,
        title: "Update Part Group",
        summary: "Rename a part group, keeping its UUID and membership; its revision rises only on change.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "group", kind: ParamKind::ClassId, required: true, summary: "Stable part-group UUID from inspection" },
            Param { name: "name", kind: ParamKind::Text, required: true, summary: "Editable group name" },
        ],
    },
    Command {
        id: part_groups::REMOVE,
        title: "Remove Part Group",
        summary: "Remove a part group. Preview memberships or rebind them to another group in one undo step.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "group", kind: ParamKind::ClassId, required: true, summary: "Stable part-group UUID from inspection" },
            Param { name: "rebind", kind: ParamKind::ClassId, required: false, summary: "Different existing group for every membership" },
            Param { name: "dry_run", kind: ParamKind::Flag, required: false, summary: "List references without removing or rebinding anything" },
        ],
    },
    Command {
        id: part_groups::INSPECT,
        title: "Inspect Part Groups",
        summary: "Read the part-group catalog without reading membership or changing history.",
        params: &[],
    },
    Command {
        id: part_groups::SET_GROUPS,
        title: "Set Part-Instance Groups",
        summary: "Replace a part instance's group set in one step. Undoable; an empty set removes its memberships.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "part_instance", kind: ParamKind::Text, required: true, summary: "Stable part-instance ID from project inspection" },
            Param { name: "groups", kind: ParamKind::ClassSet, required: true, summary: "Complete set of part-group UUIDs" },
            PREVIEW_GROUP_ASSIGNMENT,
        ],
    },
    Command {
        id: part_groups::SET_GROUPS_BULK,
        title: "Set Part-Instance Groups in Bulk",
        summary: "Replace group sets on part instances in one step. Undoable; one invalid target refuses the whole command.",
        params: &[
            EXPECTED_REVISION,
            Param { name: "part_instances", kind: ParamKind::PartGroupAssignments, required: true, summary: "Complete part_instance/groups entries" },
            PREVIEW_GROUP_ASSIGNMENT,
        ],
    },
    Command {
        id: part_groups::INSPECT_GROUPS,
        title: "Inspect Part-Instance Groups",
        summary: "Read one part instance's groups, or every grouped part instance.",
        params: &[Param {
            name: "part_instance",
            kind: ParamKind::Text,
            required: false,
            summary: "Optional part-instance ID; omit to list every part instance that belongs to a group",
        }],
    },
    Command {
        id: part_groups::FIND_GROUP_CANDIDATES,
        title: "Find Part-Group Candidates",
        summary: "Preview part-group candidates by field value. Match a named optional part field with a case-sensitive `*`/`?` pattern and return addresses and complete group sets for part_instances.set_groups. Saves nothing.",
        params: &[
            Param {
                name: "field",
                kind: ParamKind::PartFieldName,
                required: true,
                summary: "Exact, case-sensitive part-field name of 1–64 trimmed characters",
            },
            Param {
                name: "pattern",
                kind: ParamKind::GlobPattern,
                required: true,
                summary: "Whole-value pattern of 1–200 characters; `*` matches any run and `?` one character",
            },
        ],
    },
    Command {
        id: board::matching_groups::CREATE,
        title: "Create Matching Group",
        summary: "Create a length-matching group, on the board or, before there is one, for the schematic. Uses persistent nets, signal paths or differential pairs, an optional reference member, and a tolerance. Apply is one undo step, and dry run validates without editing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            MATCHING_GROUP_NAME,
            MATCHING_GROUP_MEMBERS,
            MATCHING_GROUP_REFERENCE,
            MATCHING_GROUP_TOLERANCE,
            MATCHING_GROUP_PAIR_SKEW,
            MATCHING_GROUP_DRY_RUN,
        ],
    },
    Command {
        id: board::matching_groups::UPDATE,
        title: "Update Matching Group",
        summary: "Update a length-matching group. Replaces its name, members, reference, tolerance, and pair skew limit while keeping its UUID. Apply is one undo step, and dry run validates without editing.",
        params: &[
            BOARD,
            EXPECTED_REVISION,
            MATCHING_GROUP_ID,
            MATCHING_GROUP_NAME,
            MATCHING_GROUP_MEMBERS,
            MATCHING_GROUP_REFERENCE,
            MATCHING_GROUP_TOLERANCE,
            MATCHING_GROUP_PAIR_SKEW,
            MATCHING_GROUP_DRY_RUN,
        ],
    },
    Command {
        id: board::matching_groups::REMOVE,
        title: "Remove Matching Group",
        summary: "Remove one matching group in one undo step, or validate the removal without changing the project.",
        params: &[BOARD, EXPECTED_REVISION, MATCHING_GROUP_ID, MATCHING_GROUP_DRY_RUN],
    },
    Command {
        id: board::matching_groups::INSPECT,
        title: "Inspect Matching Groups",
        summary: "Read the matching groups of the board or, before there is one, of the schematic, or one group, with members whose nets are no longer current; nothing is measured or evaluated.",
        params: &[
            BOARD,
            Param { name: "group", kind: ParamKind::ClassId, required: false, summary: "Optional matching group UUID; omit to list every group" },
        ],
    },
    Command {
        id: board::matching_groups::report::REPORT,
        title: "Matching Group Report",
        summary: "Evaluate a board's matching groups, or one group, against routed lengths without editing: each member's routed length (a net between its two pads, a path through series parts, a differential pair as the mean of its sides with its skew), the target (longest member or reference), the deviation and whether it is within tolerance, and members that cannot be measured with the reason. A path member also lists each segment's routed length, the length it still needs and the track pcb.tune_track_length would meander by default.",
        params: &[
            BOARD,
            Param { name: "group", kind: ParamKind::ClassId, required: false, summary: "Optional matching group UUID; omit to evaluate every group" },
        ],
    },
    Command { id: "edit.undo", title: "Undo", summary: "Undo the last change.", params: &[] },
    Command { id: "edit.redo", title: "Redo", summary: "Redo the last undone change.", params: &[] },
];

/// Whether `id` replaces the open project with another one, as New Project and imports do.
/// Hosts protect unsaved work and ask for approval before such commands. The KiCad import is
/// also [`headless_only`], so open editors refuse it before reaching those checks.
pub fn replaces_project(id: &str) -> bool {
    matches!(id, "project.new" | kicad_import::IMPORT | easyeda_import::IMPORT | altium_import::IMPORT)
}

/// Whether the synchronous command must stay out of live editor automation. Live hosts leave
/// these commands out of discovery and refuse them before work. A dedicated desktop worker can
/// still run a library check on an immutable capture; a model import reads STEP, so the desktop
/// runs it on a worker through `app.library_import_model`, while whole-project imports and
/// reusable schematic block codecs need off-thread preparation before an interactive editor
/// exposes them.
pub fn headless_only(id: &str) -> bool {
    matches!(
        id,
        kicad_import::IMPORT
            | easyeda_import::IMPORT
            | altium_import::IMPORT
            | library::check::CHECK
            | library::sources::PREPARE_MODEL_IMPORT
            | clipboard::blocks::CAPTURE
            | clipboard::blocks::INSERT
    )
}

/// Whether a board relation command uses the typed relation reply, independent of session scope.
/// Hosts that suppress project inspection should preserve this reply via [`Session::execute`].
pub fn is_relation_command(id: &str) -> bool {
    board::relations::commands::handles(id)
}

/// Every command there is.
pub fn catalog() -> &'static [Command] {
    CATALOG
}

/// The command with this id.
pub fn command(id: &str) -> Option<&'static Command> {
    CATALOG.iter().find(|c| c.id == id)
}

/// Why a command did not run. The project is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    Unknown(String),
    InvalidParams(String),
    /// A proposed copper edit violates clearance or would join incompatible nets.
    CopperCollision {
        blockers: std::collections::BTreeSet<String>,
    },
    /// Removal would leave authored records without their class; rebind them explicitly. Its
    /// code stays `invalid_params`, with the referencing records in `details.references`.
    ClassReferenced {
        message: String,
        references: Vec<class_references::ClassReference>,
    },
    /// A copper edit would join two nets. `details` locate the join: the nets, the edited
    /// object (with its route segment or vertex index when known), the obstacle, layer and point.
    JoinsNets {
        message: String,
        details: Value,
    },
    /// The command is real, but can't run in this state, like undo with nothing to undo.
    Unavailable(String),
    /// The edit was prepared against a revision different from `current`.
    StaleRevision {
        current: u64,
    },
    /// Annotation was reviewed at an older revision; include parts with changed designators, locks or placements.
    StaleAnnotation {
        current: u64,
        part_instances: Vec<String>,
    },
    /// An id names nothing in the project; some lookups report an id not of the expected form
    /// this way too.
    NotFound(String),
    /// The edit would exceed a fixed limit.
    CapExceeded(String),
    /// The selection exceeds the caller's limit; none of the objects were edited.
    PropertyCap {
        matched: usize,
        max_objects: usize,
    },
    /// A checked relation edit could not be approved or requires explicit review.
    RelationRefused {
        reason: &'static str,
        message: String,
        rows: Value,
    },
    /// The call states a command API version other than this build's.
    VersionMismatch {
        command: String,
        stated: u64,
        current: u32,
    },
    /// A scoped session may not run this known command.
    OutOfScope {
        command: &'static str,
    },
    /// A parameter value the command understood but refused, reported as `invalid_params`
    /// with a stable snake_case `reason` in [`Self::details`] that clients can branch on.
    InvalidValue {
        reason: &'static str,
        message: String,
    },
    /// A refused value like [`Self::InvalidValue`] that names the objects it is about: their IDs
    /// sit in [`Self::details`] beside `reason`, so clients need not parse the message.
    InvalidObjects {
        reason: &'static str,
        message: String,
        /// Object IDs by role, such as `via` and `track`; `reason` is added beside them.
        objects: serde_json::Map<String, Value>,
    },
    /// Zones of several nets contain a via's point, so the caller must choose its net. Reported as
    /// `invalid_params` with reason `choose_via_net` and the active nets in `choices`.
    ChooseViaNet {
        message: String,
        choices: Vec<board::via_nets::ZoneNetChoice>,
    },
    /// A requested circular route centerline radius is below half the track width, where the
    /// arc's copper would overlap itself. Reported as `invalid_params` with `reason =
    /// "radius_too_small"` and the width, radius and minimum radius in [`Self::details`].
    RadiusTooSmall {
        message: String,
        details: Value,
    },
}

impl CommandError {
    /// The stable code clients branch on; see [`error_codes`].
    pub fn code(&self) -> error_codes::ErrorCode {
        use error_codes::ErrorCode;
        match self {
            Self::Unknown(_) => ErrorCode::UnknownCommand,
            Self::InvalidParams(_)
            | Self::CopperCollision { .. }
            | Self::InvalidValue { .. }
            | Self::InvalidObjects { .. }
            | Self::JoinsNets { .. }
            | Self::ChooseViaNet { .. }
            | Self::RadiusTooSmall { .. } => ErrorCode::InvalidParams,
            Self::Unavailable(_) | Self::RelationRefused { .. } => ErrorCode::Unavailable,
            Self::StaleRevision { .. } | Self::StaleAnnotation { .. } => ErrorCode::StaleRevision,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::CapExceeded(_) | Self::PropertyCap { .. } => ErrorCode::CapExceeded,
            Self::VersionMismatch { .. } => ErrorCode::VersionMismatch,
            Self::OutOfScope { .. } => ErrorCode::OutOfScope,
            // Published as `invalid_params`, as before; `details.references` is the added part.
            Self::ClassReferenced { .. } => ErrorCode::InvalidParams,
        }
    }

    /// Machine-readable facts about the failure, an empty object when there are none. Keys are
    /// only ever added.
    pub fn details(&self) -> Value {
        match self {
            Self::StaleRevision { current } => json!({"current_revision": current}),
            Self::RelationRefused { reason, rows, .. } => json!({"reason":reason,"rows":rows}),
            Self::VersionMismatch { command, stated, current } => json!({"command": command, "stated_version": stated, "current_version": current}),
            Self::OutOfScope { command } => json!({"command": command, "scope": SessionScope::ReadOnly.as_str()}),
            Self::StaleAnnotation { current, part_instances } => json!({"current_revision":current,"part_instances":part_instances}),
            Self::CopperCollision { blockers } => json!({"blockers": blockers}),
            Self::PropertyCap { matched, max_objects } => {
                json!({"matched":matched,"changed":0,"already_ok":0,"refused":matched,"max_objects":max_objects})
            }
            Self::ClassReferenced { references, .. } => json!({"references": references}),
            Self::InvalidValue { reason, .. } => json!({"reason": reason}),
            Self::InvalidObjects { reason, objects, .. } => {
                let mut details = objects.clone();
                details.insert("reason".into(), json!(reason));
                Value::Object(details)
            }
            Self::JoinsNets { details, .. } | Self::RadiusTooSmall { details, .. } => details.clone(),
            Self::ChooseViaNet { choices, .. } => json!({"reason": "choose_via_net", "choices": choices}),
            _ => json!({}),
        }
    }
}

impl std::fmt::Display for CommandError {
    /// The message for people, with the current revision or referenced record IDs where relevant.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "unknown command `{id}`"),
            Self::InvalidParams(m)
            | Self::Unavailable(m)
            | Self::NotFound(m)
            | Self::CapExceeded(m)
            | Self::InvalidValue { message: m, .. }
            | Self::InvalidObjects { message: m, .. }
            | Self::JoinsNets { message: m, .. }
            | Self::ChooseViaNet { message: m, .. }
            | Self::RadiusTooSmall { message: m, .. } => f.write_str(m),
            Self::CopperCollision { .. } => f.write_str("The compound route violates copper clearance or intended net membership."),
            Self::StaleRevision { current } => write!(f, "project changed, inspect the current revision ({current}) and retry"),
            Self::RelationRefused { message, .. } => f.write_str(message),
            Self::VersionMismatch { command, stated, current } => write!(
                f,
                "`{command}` was requested with command API version {stated}, but this session runs version {current}; refresh the command catalog"
            ),
            Self::OutOfScope { command } => write!(f, "`{command}` cannot run in a read-only session"),
            Self::PropertyCap { matched, max_objects } => write!(f, "{matched} objects match, exceeding max_objects ({max_objects})"),
            Self::StaleAnnotation { current, part_instances } => {
                write!(f, "annotation preview is stale at revision {current}; preview again")?;
                if !part_instances.is_empty() {
                    write!(f, "; changed part instances: {}", part_instances.iter().take(8).map(String::as_str).collect::<Vec<_>>().join(", "))?;
                    if part_instances.len() > 8 {
                        write!(f, " and {} more", part_instances.len() - 8)?;
                    }
                }
                Ok(())
            }
            Self::ClassReferenced { message, references } => {
                write!(
                    f,
                    "{message} References: {}",
                    references.iter().map(class_references::ClassReference::record_id).collect::<Vec<_>>().join(", ")
                )
            }
        }
    }
}

impl std::error::Error for CommandError {}

/// The persistent address of a schematic sheet within a project. Names and file paths are not
/// identities; this address survives edits and saves, but does not identify a runtime opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetTarget {
    project: uuid::Uuid,
    sheet: uuid::Uuid,
}

#[cfg(test)]
std::thread_local! {
    static DESIGNATOR_METADATA_PREPARATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A typed project snapshot. History and background saves share immutable collections.
#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    id: uuid::Uuid,
    /// Allocation metadata is retained across undo and saved once the watermark format is adopted.
    numeric_id_high_water: Option<u64>,
    /// Ordered authored sheets. A projection chooses a sheet without changing this collection.
    sheets: Arc<Vec<sheets::SchematicSheet>>,
    /// Transient immutable projection; canonical session snapshots always use index zero.
    sheet_index: usize,
    /// Logical components own their definition, reference and value.
    components: Arc<BTreeMap<u64, PartInstance>>,
    /// Part-owned choices kept separately to share the component table across selection edits.
    pin_functions: Arc<pin_functions::Selections>,
    /// Which supply pins each decoupling capacitor serves.
    decoupling: Arc<decoupling::Decoupling>,
    /// Which category field holds the voltage rating, and how much of it may be used.
    rating_rules: Arc<erc::voltage_rating::Rules>,
    /// Accepted ERC findings, in finding order.
    erc_waivers: Arc<Vec<erc::waivers::Waiver>>,
    /// Derived index of each placed component unit to its symbol ID.
    units: Arc<BTreeMap<(u64, String), u64>>,
    /// Whether labels show the other pages of their signals; none while they do not.
    page_reference_settings: Option<page_references::Settings>,
    /// The page references last read, shared by snapshots and checked against their records.
    page_references: Arc<std::sync::Mutex<Option<page_references::Cached>>>,
    /// Unplaced package choices are project-owned while no physical board exists.
    schematic_packages: Arc<board::assignment::SchematicPackages>,
    board: Arc<Board>,
    /// Project-wide name resolution shared by all immutable sheet projections.
    named_graph: Arc<OnceLock<Connectivity>>,
    /// Exact binary payloads addressed by their project asset paths.
    asset_payloads: Arc<persistence::assets::Payloads>,
    /// Session-only verified STEP bytes. Never serialized or published with the project.
    linked_steps: Arc<BTreeMap<String, Arc<[u8]>>>,
    /// Link or Embed for pinned 3D model records: the project default and per-model choices.
    model_storage: Arc<part_instances::model_storage::ModelStorage>,
    /// Embedded model asset paths the open found but did not adopt, because their bytes differ
    /// from every embedded record that names them. Model states report these as `hash_mismatch`
    /// until the project is opened again; nothing saves them.
    rejected_model_assets: Arc<std::collections::BTreeSet<String>>,
    /// Disposable technical graphics, keyed to immutable board and component allocations.
    board_graphics: Arc<std::sync::Mutex<board::view::GraphicsCache>>,
    /// One disposable fill slot, keyed by immutable board/electrical/rule input allocations.
    board_fill: Arc<std::sync::Mutex<board::fill::Cache>>,
    /// One retained physical via-contact report, keyed by the fill observation it came from.
    via_contacts: Arc<std::sync::Mutex<Option<board::via_nets::ViaContactCache>>>,
    /// The older format this snapshot was migrated from when it was opened, if any.
    upgraded_from: Option<u32>,
    /// Versioned project storage metadata; absent for untouched flat-board files.
    layout: Option<persistence::layout::Layout>,
    /// Shared single-use identity; absent until legacy storage metadata is adopted.
    circuit_use: Option<uuid::Uuid>,
    /// Sparse identity authority; current connectivity remains derived from the schematic.
    net_registry: Arc<nets::Registry>,
    /// Validation evidence for the exact immutable non-pair registry and graph inputs.
    net_records_proof: nets::RecordsProofCache,
    /// Authored dimensional class definitions, independent of net assignments and boards.
    net_classes: Arc<net_classes::Catalog>,
    /// Scoped design rules in ascending identity order, owned by the project beside its classes.
    design_rules: Arc<Vec<Arc<design_rules::Rule>>>,
    /// Project-owned schematic intent keyed by stable directive UUID.
    schematic_directives: Arc<Vec<directives::Directive>>,
    /// The project's own parameter values, `@project.Name`; stored only from project/22.
    parameters: Arc<parameters::Parameters>,
    /// Immutable profile payloads are shared across project snapshots and history.
    assembly_profiles: Arc<board::assembly_profile::Catalog>,
    /// Offline lifecycle assessments are authored independently of immutable definitions.
    local_library: Arc<library::sources::inventory::LocalLibrary>,
    lifecycle: Arc<library::sources::lifecycle::Assessments>,
    /// Authored fabrication selections, sorted by stable recipe ID and shared by Undo.
    output_recipes: Arc<Vec<board::output_recipe::Recipe>>,
    /// Sheet-owned analysis settings and probes. Solver output is transient.
    simulation_setups: Arc<simulation_setup::Configurations>,
    /// Review comments pinned to sheets and the board, each stored as its own document.
    review_comments: Arc<review_comments::Comments>,
    /// Whether the stored project owns its `comments` folder. It stays set after the last comment
    /// is deleted, so a comment merged in from another branch is still read.
    owns_comments: bool,
    /// Authored assembly variants of the board, sorted by stable variant ID and shared by Undo.
    assembly_variants: Arc<Vec<board::assembly::variants::Variant>>,
    /// Authored part groups, independent of membership.
    part_groups: Arc<part_groups::Catalog>,
    /// Explicit part-group memberships, sorted by part instance and group; stored with the instances.
    part_group_memberships: Arc<part_groups::Memberships>,
    /// Retain the compact storage choice after opening, independent of membership identity.
    prefer_compact_part_groups: bool,
}

impl Project {
    /// Stable project identity, available even when no physical board exists.
    pub fn id(&self) -> uuid::Uuid {
        self.id
    }
    /// Resolve a packaged asset from this immutable project snapshot.
    pub fn asset_payload(&self, path: &str) -> Option<&[u8]> {
        self.asset_payloads.get(path).map(AsRef::as_ref)
    }

    /// The exact lifecycle assertions and project policy adopted into this snapshot.
    pub fn lifecycle(&self) -> &library::sources::lifecycle::Assessments {
        &self.lifecycle
    }

    /// The board's validated layer catalog and uniform rigid stackup, if explicitly initialized.
    /// Legacy projects retain an unspecified setup until a supported initialization is requested.
    pub fn board_setup(&self) -> Option<&board::setup::BoardSetup> {
        self.board.setup.as_ref()
    }

    /// Address this snapshot’s schematic projection. Session snapshots default to the first sheet.
    pub fn sheet_target(&self) -> SheetTarget {
        SheetTarget { project: self.id, sheet: self.sheet_id }
    }

    /// Return this snapshot's addressed sheet symbols in placement order.
    pub fn symbols(&self) -> &[SymbolPlacement] {
        &self.symbols
    }

    /// Return the logical components in stable component ID order.
    pub fn components(&self) -> impl Iterator<Item = &PartInstance> {
        self.components.values()
    }

    /// Adopt storage metadata after an edit introduces a locked part. Decoding already
    /// validates these requirements, and ordinary edits, removals and history retain them.
    /// The caller knows from the changed part that a lock was introduced; do not scan the map.
    pub(crate) fn prepare_designator_metadata(&mut self) -> Result<(), String> {
        #[cfg(test)]
        DESIGNATOR_METADATA_PREPARATIONS.with(|calls| calls.set(calls.get() + 1));
        self.prepare_storage_metadata()
    }

    /// Adopt board folders, sheet occurrences and the numeric watermark for records that need
    /// current storage; each step runs only when it is missing.
    pub(crate) fn prepare_storage_metadata(&mut self) -> Result<(), String> {
        if self.layout.is_none() {
            *self = self.with_board_folders(".")?;
        }
        if !self.has_sheet_occurrences() {
            *self = self.with_sheet_occurrences()?;
        }
        if self.numeric_id_high_water.is_none() {
            self.numeric_id_high_water = Some(self.allocation_high_water());
        }
        Ok(())
    }

    /// Whether a live component belongs in this project's current physical board
    /// input. Board exclusion is independent of population, BOM, simulation and
    /// position-file settings; unknown component identities are not eligible.
    pub fn component_is_board_eligible(&self, id: u64) -> bool {
        self.components.get(&id).is_some_and(|component| !component.metadata.attributes.exclude_from_board)
    }

    /// Resolve a stable symbol ID in the addressed sheet's ordered placements.
    pub fn symbol(&self, id: &str) -> Option<&SymbolPlacement> {
        let id = schematic::wiring::parse_id(id, "symbol-")?;
        self.symbol_index(id).map(|index| &self.symbols[index])
    }

    /// Reject a reference already owned by a different part instance in the project.
    fn check_reference_available(&self, owner: u64, reference: &str) -> Result<(), CommandError> {
        if self.components.values().any(|other| other.ordinal != owner && other.reference == reference) {
            return Err(CommandError::InvalidParams(format!("another component is already {reference}")));
        }
        Ok(())
    }

    /// Groups of physical part instances currently sharing the same displayed reference,
    /// ordered by displayed reference and then ascending part ordinal.
    pub fn duplicate_references(&self) -> Vec<annotation::DuplicateReference> {
        let mut by_reference: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for part in self.components.values() {
            by_reference.entry(part.reference()).or_default().push(part.id());
        }
        by_reference
            .into_iter()
            .filter(|(_, parts)| parts.len() > 1)
            .map(|(reference, part_instances)| annotation::DuplicateReference { reference: reference.to_owned(), part_instances })
            .collect()
    }

    /// Resolve a placement's owner in this snapshot. Foreign placements may have no component.
    pub fn component(&self, symbol: &SymbolPlacement) -> Option<&PartInstance> {
        self.components.get(&symbol.component)
    }

    /// Retire live parts through the board's accepted-state policy. Last visible
    /// shared fields become retained display metadata; package/terminal and
    /// connection acceptance remain unchanged until a reviewed update. Refuse
    /// the batch before mutating when any part would immediately remove a
    /// locked footprint.
    pub(crate) fn retire_components(&mut self, ids: impl IntoIterator<Item = u64>) -> Result<(), CommandError> {
        let ids: std::collections::BTreeSet<u64> = ids.into_iter().collect();
        let immediate = ids
            .iter()
            .filter(|&&id| !self.board.retains_retired_component(id))
            .filter_map(|&id| self.board.footprint_for_part_instance(id))
            .map(Some);
        board::transform::require_unlocked_placements(self, immediate)?;
        for id in ids {
            let component = Arc::make_mut(&mut self.components).remove(&id);
            if self.pin_functions.owner(id).is_some() {
                Arc::make_mut(&mut self.pin_functions).remove(id);
            }
            // A tie to a part that goes away stays, so the check can report it.
            if self.decoupling.tie(id).is_some() {
                Arc::make_mut(&mut self.decoupling).remove(id);
            }
            Arc::make_mut(&mut self.schematic_packages).remove_component(id);
            Arc::make_mut(&mut self.board).remove_component(id, component.as_ref());
        }
        Ok(())
    }

    /// Return the owning component's reference, or empty text for a foreign placement.
    pub fn reference(&self, symbol: &SymbolPlacement) -> String {
        self.component(symbol).map_or_else(String::new, |component| component.reference.clone())
    }

    /// Return the owning component's value, or empty text for a foreign placement.
    pub fn value(&self, symbol: &SymbolPlacement) -> &str {
        self.component(symbol).map_or("", PartInstance::value)
    }

    /// Return the owning component's presentation value (see [`PartInstance::display_value`]), or empty text.
    pub fn display_value(&self, symbol: &SymbolPlacement) -> std::borrow::Cow<'_, str> {
        self.component(symbol).map_or("".into(), PartInstance::display_value)
    }

    /// Units of an existing part that can still be placed, including on another sheet.
    pub fn available_units(&self, component: &str) -> Vec<&schematic::SymbolUnit> {
        let Some(id) = schematic::wiring::parse_id(component, "component-") else {
            return Vec::new();
        };
        self.components
            .get(&id)
            .map(|part| part.definition.units.iter().filter(|unit| !self.units.contains_key(&(id, unit.unit_id().to_owned()))).collect())
            .unwrap_or_default()
    }

    /// Resolve one placed appearance of a logical part terminal across all sheets.
    pub(crate) fn component_terminal(&self, component: u64, pin: &str) -> Option<Terminal> {
        self.component_terminals(component, pin).next()
    }

    /// Index one placed appearance per logical terminal, taking the first in the same stable
    /// unit-ID order as `component_terminal`, without scanning a unit for every footprint pad.
    fn first_component_terminals(&self, component: u64) -> BTreeMap<String, Terminal> {
        let mut terminals = BTreeMap::new();
        if let Some(part) = self.components.get(&component) {
            for ((_, unit), symbol) in self.units.range((component, String::new())..).take_while(|((owner, _), _)| *owner == component) {
                if let Some(definition) = part.definition.unit(unit) {
                    for terminal in Terminal::for_symbol(*symbol, definition) {
                        terminals.entry(terminal.number().to_owned()).or_insert(terminal);
                    }
                }
            }
        }
        terminals
    }

    /// Every placed appearance in stable unit-ID order. The part/unit index avoids scanning
    /// unrelated placements for each pin during board capture and cross-probing.
    pub(crate) fn component_terminals<'a>(&'a self, component: u64, pin: &'a str) -> impl Iterator<Item = Terminal> + 'a {
        let definition = self.components.get(&component).map(|part| &part.definition);
        self.units
            .range((component, String::new())..)
            .take_while(move |((owner, _), _)| *owner == component)
            .filter_map(move |((_, unit), symbol)| Terminal::from_number(*symbol, definition?.unit(unit)?, pin))
    }

    /// The older single-document format migrated when this snapshot was opened, such as 1.
    /// Saving does not mutate snapshots; reopening a split project returns `None`.
    pub fn upgraded_from(&self) -> Option<u32> {
        self.upgraded_from
    }

    /// Return committed wires on this snapshot's addressed sheet in placement order.
    pub fn wires(&self) -> &[Wire] {
        &self.wires
    }

    /// Look up a terminal's symbol by its stable ID, without scanning the sheet.
    pub fn terminal_symbol(&self, terminal: Terminal) -> Option<&SymbolPlacement> {
        self.symbol_index(terminal.symbol).map(|index| &self.symbols[index])
    }

    /// Resolve the current coordinates of a terminal in this snapshot.
    pub fn terminal_position(&self, terminal: Terminal) -> Option<Point> {
        let symbol = self.terminal_symbol(terminal)?;
        let index = symbol.unit_definition().pin_index(terminal.number())?;
        symbol.pins().get(index).copied()
    }

    /// Return cached sheet connectivity with project-wide readable naming and qualification.
    /// Geometry-only edits can share the result when topology and naming inputs are unchanged;
    /// authored contact, reference, definition and occurrence-path changes invalidate it.
    pub fn connectivity(&self) -> &Connectivity {
        self.connectivity.get_or_init(|| self.named_connectivity(false))
    }

    /// Inspect the schematic in the shared command format, without including the board.
    /// Each symbol reports its stored `value` and the `display_value` drawn on the sheet.
    pub fn inspect_schematic(&self) -> Value {
        json!({
            "symbols": self.symbols.iter().map(|symbol| self.inspect_symbol(symbol)).collect::<Vec<_>>(),
            "wires": self.wires.iter().map(|wire| self.inspect_wire(wire)).collect::<Vec<_>>(),
            "junctions": self.junctions().map(|(id, point)| self.inspect_junction(id, point)).collect::<Vec<_>>(),
            "net_labels": self.net_labels.iter().map(net_labels::Label::inspect).collect::<Vec<_>>(),
            "texts": self.texts.iter().map(|text| text.inspect()).collect::<Vec<_>>(),
            "graphics": self.graphics.iter().map(|graphic| graphic.inspect()).collect::<Vec<_>>(),
            "buses": self.buses.iter().map(buses::Bus::inspect).collect::<Vec<_>>(),
            "bus_entries": self.inspect_bus_entries(),
            "netlist": self.connectivity().inspect(),
            "sheet_symbols": self.subsheets.iter().map(|block| self.inspect_sheet_symbol(block)).collect::<Vec<_>>(),
            "hierarchical_labels": self.labels.iter().map(Self::inspect_hierarchical_label).collect::<Vec<_>>(),
        })
    }

    /// One `symbols` record of [`Self::inspect_schematic`], shared with sheet inspection.
    pub(crate) fn inspect_symbol(&self, symbol: &SymbolPlacement) -> Value {
        let mut value = symbol.inspect(&self.reference(symbol), self.value(symbol), self.pin_functions.owner(symbol.component));
        value["display_value"] = json!(self.display_value(symbol));
        value["available_units"] = json!(self.available_units(&symbol.component_id()).iter().map(|unit| unit.unit_id()).collect::<Vec<_>>());
        value
    }

    /// One `wires` record of [`Self::inspect_schematic`], with its drawn `path`.
    pub(crate) fn inspect_wire(&self, wire: &Wire) -> Value {
        let mut inspected = wire.inspect();
        inspected["path"] = json!(self.wire_path(wire));
        inspected
    }

    /// One `junctions` record of [`Self::inspect_schematic`].
    pub(crate) fn inspect_junction(&self, id: u64, point: Point) -> Value {
        let mut value = json!({"id": format!("junction-{id}"), "x_nm": point.x_nm, "y_nm": point.y_nm});
        if self.no_connect_ends.contains(&id) {
            value["no_connect"] = json!(true);
        }
        value
    }

    /// One `sheet_symbols` record of [`Self::inspect_schematic`], with its pins.
    pub(crate) fn inspect_sheet_symbol(&self, block: &hierarchy::SheetSymbol) -> Value {
        let pins = self.sheet_pins(block).map(|pin| {
            json!({"endpoint":WireEndpoint::SheetPin(pin.label.id).inspect(),"name":pin.label.name,"direction":pin.label.direction,"at":pin.at})
        });
        json!({
            "id": format!("sheet-symbol-{}", block.id),
            "child": block.child,
            "name": self.child_name(block),
            "at": block.at,
            "size": self.sheet_symbol_size(block),
            "pins": pins.collect::<Vec<_>>(),
        })
    }

    /// One `hierarchical_labels` record of [`Self::inspect_schematic`]. `orientation` is the way
    /// the drawn label faces, including the direction-derived default.
    pub(crate) fn inspect_hierarchical_label(label: &hierarchy::Label) -> Value {
        json!({"id":format!("label-{}",label.id),"name":label.name,"direction":label.direction,"orientation":label.orientation(),"at":label.at,"endpoint":WireEndpoint::Label(label.id).inspect()})
    }

    /// Add `effective_fields` to each symbol of this sheet's [`Self::inspect_schematic`] reply:
    /// every drawn field's sheet anchor, rotation and justification, including fields at their
    /// automatic default, by the rule the canvas draws with. Computed only on request, so the
    /// default inspection keeps its cost. A reply without `symbols` is left unchanged.
    pub fn add_effective_fields(&self, schematic: &mut Value) {
        let Some(symbols) = schematic.get_mut("symbols").and_then(Value::as_array_mut) else { return };
        for (symbol, value) in self.symbols.iter().zip(symbols) {
            value["effective_fields"] = json!(
                self.component(symbol)
                    .map(|part| {
                        schematic::fields::drawn_resolved(
                            self,
                            symbol,
                            &symbol.display_reference(part.reference()),
                            &part.display_value(),
                            &part.metadata,
                        )
                        .iter()
                        .map(|field| field.inspect(symbol.position))
                        .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            );
        }
    }

    /// Whether these snapshots belong to the same project, even across revisions.
    pub fn same_document(&self, other: &Self) -> bool {
        self.id == other.id
    }

    /// Copy this snapshot under another name, for a save that names the project after its file.
    /// Uses the same validation as `project.rename` and reconciles nets if electrical
    /// name substitution changes.
    pub fn renamed(&self, name: &str) -> Result<Self, CommandError> {
        self.with_checked_name(name_param(&json!({"name": name}))?, 0)
    }

    /// Retain connectivity and relation caches when electrical names stay equal. A name
    /// change that affects a net must pass the same final board checks as other edits.
    fn with_checked_name(&self, name: String, revision: u64) -> Result<Self, CommandError> {
        let mut next = Self { name, ..self.clone() };
        if self.name != next.name && self.electrical_names_change(&next) {
            next.named_graph = Arc::default();
            for sheet in Arc::make_mut(&mut next.sheets) {
                sheet.connectivity = Arc::default();
            }
            next.reconcile_nets(Some(self))?;
            Session::finalize_relations(Some(self), &mut next, revision, &board::relations::RelationInput::default())?.require_no_decisions()?;
            if Session::needs_directives_size_check(Some(self), &next) {
                let checked = Arc::new(next);
                persistence::check_documents_size(checked.clone()).map_err(CommandError::InvalidParams)?;
                next = Arc::unwrap_or_clone(checked);
            }
        }
        Ok(next)
    }

    /// Whether two snapshots share terminal groups and readable pin/net presentation.
    pub fn same_connectivity(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.connectivity, &other.connectivity)
    }

    /// Find the placed board pad for a terminal on any sheet, if a footprint is assigned.
    pub fn pad_for_terminal(&self, terminal: Terminal) -> Option<Pad> {
        let board = self.board_target()?;
        self.board
            .pad_for(self.all_symbols().find(|symbol| symbol.ordinal == terminal.symbol)?.component, terminal.number())
            .map(|pad| pad.on_board(board.board))
    }

    /// Locate a mapped physical pad in board coordinates.
    pub fn pad_position(&self, pad: Pad) -> Option<Point> {
        let board = self.board_target()?;
        if pad.board.is_some_and(|id| id != board.board) {
            return None;
        }
        self.board.pad_position(pad)
    }

    /// Find the schematic terminal corresponding to a placed board pad.
    pub fn terminal_for_pad(&self, pad: Pad) -> Option<Terminal> {
        let board = self.board_target()?;
        if pad.board.is_some_and(|id| id != board.board) {
            return None;
        }
        let (component, pin) = self.board.component_pin_for(pad)?;
        self.component_terminal(component, pin)
    }

    /// Find the stable symbol ID in the ID-ordered placement records.
    fn symbol_index(&self, id: u64) -> Option<usize> {
        self.symbols
            .binary_search_by_key(&id, |symbol| {
                #[cfg(test)]
                pin_functions::PLACEMENT_COMPARISONS.set(pin_functions::PLACEMENT_COMPARISONS.get() + 1);
                symbol.ordinal
            })
            .ok()
    }
}

/// A history entry either exchanges an authored snapshot or asks the host to restore local state.
/// An authored snapshot carries the part-group membership bytes it retains that the next
/// snapshot toward the current state does not share ([`retained_membership_bytes`]).
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
enum HistoryEntry {
    /// The snapshot being left, its retained membership bytes, and whether a whole-project
    /// replacement was in effect for it.
    Project(Option<Arc<Project>>, usize, bool),
    Local(Arc<dyn std::any::Any + Send + Sync>),
}

impl HistoryEntry {
    /// Save metadata adoption touches authored snapshots only.
    fn project_mut(&mut self) -> Option<&mut Option<Arc<Project>>> {
        match self {
            Self::Project(project, _, _) => Some(project),
            Self::Local(_) => None,
        }
    }

    /// Membership bytes only this entry keeps alive; local entries keep none.
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Project(_, bytes, _) => *bytes,
            Self::Local(_) => 0,
        }
    }
}

/// Part-group membership bytes `previous` keeps that `next` does not share. Snapshots that share
/// the membership index cost nothing and need no walk; otherwise one merge walk counts the copied
/// index and every per-instance set allocation that `next` does not reuse.
fn retained_membership_bytes(previous: Option<&Project>, next: Option<&Project>) -> usize {
    let Some(previous) = previous else { return 0 };
    match next {
        Some(next) if Arc::ptr_eq(&previous.part_group_memberships, &next.part_group_memberships) => 0,
        Some(next) => previous.part_group_memberships.unshared_bytes(&next.part_group_memberships),
        None => previous.part_group_memberships.unshared_bytes(&part_groups::Memberships::default()),
    }
}

#[cfg(test)]
impl HistoryEntry {
    /// Access authored snapshots in tests that exercise only the document history.
    fn project(&self) -> Option<&Arc<Project>> {
        match self {
            Self::Project(project, _, _) => project.as_ref(),
            Self::Local(_) => None,
        }
    }

    /// Refused commands must preserve the exact allocations and the kind of every history entry.
    fn same_entry(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Project(Some(a), _, a_replaced), Self::Project(Some(b), _, b_replaced)) => Arc::ptr_eq(a, b) && a_replaced == b_replaced,
            (Self::Project(None, _, a_replaced), Self::Project(None, _, b_replaced)) => a_replaced == b_replaced,
            (Self::Local(a), Self::Local(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// A validated snapshot prepared for opening in an empty session. The host can prepare it
/// on a file worker, then install it without scanning project objects on the UI thread.
#[derive(Debug)]
pub struct PreparedOpen {
    project: Arc<Project>,
    highest: u64,
}

impl PreparedOpen {
    /// Reserve numeric IDs and normalize the sheet projection before crossing to the UI.
    pub fn for_empty_session(project: Arc<Project>) -> Self {
        let project = Project::with_allocation_watermark(project, None);
        let highest = project.highest_id();
        let project = if project.sheet_index == 0 { project } else { Arc::new(Project { sheet_index: 0, ..Project::clone(&project) }) };
        Self { project, highest }
    }
}

/// The open project and its history. Editor views share this authority; headless MCP owns a
/// separate session. Window placement and navigation are not part of the project history.
#[derive(Debug)]
pub struct Session {
    /// Command authority fixed at construction, never part of a document.
    scope: SessionScope,
    /// Runtime authority shared only by clearance captures from this session, never persisted.
    clearance_identity: Arc<()>,
    /// One disposable captured-board query cache; history snapshots never retain this cache.
    clearance_cache: std::sync::Mutex<Option<board::clearance::Cached>>,
    /// Reuse one exact native headroom measurement across pair-only edits, not across other edits.
    pair_document_budget: std::sync::Mutex<Option<(std::sync::Weak<Project>, persistence::PairDocumentBudget)>>,
    libraries: Arc<library::sources::Catalog>,
    /// Host-injected synthetic observations, deliberately outside project and library history.
    supply_fixtures: Option<std::collections::BTreeMap<library::parts::Reference, Option<supply_fixtures::Snapshot>>>,
    project: Option<Arc<Project>>,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    /// The host consumes this notification within the command that produced it.
    local_history_step: Option<edits::LocalHistoryStep>,
    /// Increases with every authored change, including authored Undo and Redo.
    revision: u64,
    /// Revision at the latest file adoption. View bindings use it to distinguish reopening the
    /// same persistent project from an edit or undo within the current history.
    history_root_revision: u64,
    /// Whether a command that replaces the whole project succeeded since the last file open.
    /// Never persisted; hosts use it to retire a saved location even when a deterministic
    /// replacement keeps the opened project's ID.
    project_replaced: bool,
    /// Lazily allocated cursor authority, renewed at file opens, closes and save metadata adoption.
    inspection_opening: OnceLock<Result<uuid::Uuid, CommandError>>,
    /// One disposable serialized project summary for paged `kind: "summary"` reads; never retained by history snapshots.
    inspection_summary_cache: std::sync::Mutex<Option<inspection_page::CachedSummary>>,
    /// One runtime-only review capability; never serialized or counted as an authored edit.
    update_plan: Option<board::relations::ReviewSlot>,
    relation_stage: board::relations::RelationStage,
    /// Only the closed generic preview dispatcher constructs this one-use private capture.
    relation_capture: Option<(board::relations::RelationInput, Option<board::relations::Prepared>)>,
    /// Session-local salt for plane reviews, initialized on demand and never persisted or included in history.
    plane_review_identity: std::sync::OnceLock<uuid::Uuid>,
    /// Session-local salt for test-point report openings, initialized by the first report and
    /// never persisted or included in history.
    test_point_report_identity: std::sync::OnceLock<uuid::Uuid>,
    /// One runtime-only setup review, never retained by authored history snapshots.
    setup_preview: Option<board::setup::preview::CachedPreview>,
    /// One runtime-only annotation review, retained across edits to diagnose stale proposals.
    annotation_preview: Option<annotation::ReviewedPreview>,
    /// The latest library adoption review, never part of the project or its history.
    adoption_preview: Option<Arc<library::sources::AdoptionPreview>>,
    /// The latest on-demand ERC run of this opening. Edits keep it so it can be reported
    /// stale; never part of a document or history snapshot.
    erc: Option<Arc<erc::Report>>,
    /// Isolated sheet transactions reconcile only after returning to the canonical project.
    defer_net_reconciliation: bool,
    /// Old-to-new anchor relocations captured during an isolated sheet transaction for
    /// deferred net reconciliation when committing back to the canonical project.
    relocated_net_anchors: BTreeMap<nets::Anchor, nets::Anchor>,
    /// Told about each new history root and committed edit; never part of the project.
    observer: Option<Arc<dyn edits::EditObserver>>,
    /// Wire lineage of the latest committed `schematic.draw_wire`, taken by its reply within
    /// the same command; never part of a document or history snapshot.
    wire_lineage: Option<wire::Lineage>,
    /// Nets the latest [`Self::apply`] left without any authored name. Each `apply` replaces
    /// it; `execute` replies take it and the editor reads it after its own commands.
    net_names_lost: Vec<net_labels::name_loss::NetNameLoss>,
    /// The [`Created`] object of the latest [`Self::apply`], if it made one, including one made in
    /// a sheet transaction. Each `apply` and `execute` clears it first and `execute` replies take
    /// it; never part of a document or history snapshot.
    created: Option<Created>,
    /// Why the latest prepared edit could not embed each model it newly pins in Embed, taken
    /// when an edit publishes; never part of a document or history snapshot.
    model_refusals: std::sync::Mutex<Vec<(library::parts::Reference, String)>>,
    /// The revision an edit published and its warnings for models it newly pins in Embed
    /// without their bytes; never part of a document or history snapshot.
    model_notices: (u64, Vec<Value>),
    /// STEP verdicts of model bytes by SHA-256, shared with model state jobs; derived data only.
    model_reads: board::model_states::ReadCache,
}

impl Default for Session {
    /// Start with the bundled native sources; no project or authored history exists yet.
    fn default() -> Self {
        Self::empty_with_libraries(Arc::new(library::sources::Catalog::bundled()))
    }
}

impl Session {
    /// A scratch session sharing an existing catalog need not parse the bundled sources again.
    fn empty_with_libraries(libraries: Arc<library::sources::Catalog>) -> Self {
        Self {
            scope: SessionScope::Edit,
            clearance_identity: Arc::new(()),
            clearance_cache: std::sync::Mutex::new(None),
            pair_document_budget: std::sync::Mutex::new(None),
            libraries,
            supply_fixtures: None,
            project: None,
            undo: Vec::new(),
            redo: Vec::new(),
            local_history_step: None,
            revision: 0,
            history_root_revision: 0,
            project_replaced: false,
            inspection_opening: OnceLock::new(),
            inspection_summary_cache: std::sync::Mutex::new(None),
            update_plan: None,
            relation_stage: board::relations::RelationStage::Outer,
            relation_capture: None,
            plane_review_identity: std::sync::OnceLock::new(),
            test_point_report_identity: std::sync::OnceLock::new(),
            setup_preview: None,
            annotation_preview: None,
            adoption_preview: None,
            erc: None,
            defer_net_reconciliation: false,
            relocated_net_anchors: BTreeMap::new(),
            observer: None,
            wire_lineage: None,
            net_names_lost: Vec::new(),
            created: None,
            model_refusals: std::sync::Mutex::new(Vec::new()),
            model_notices: (0, Vec::new()),
            model_reads: Default::default(),
        }
    }

    pub fn project(&self) -> Option<&Project> {
        self.project.as_deref()
    }

    /// Share the exact current snapshot with a background save without copying model data.
    pub fn snapshot(&self) -> Option<Arc<Project>> {
        self.project.clone()
    }

    /// Report later history roots and committed edits to `observer`, replacing any earlier one,
    /// or stop reporting with `None`. Edits come from [`Self::apply`] and
    /// [`Self::commit_copper_edit`]; roots from opens and from adopted save metadata, so every
    /// change to the current project reaches the observer. An open project is reported at once as the first root, so
    /// the observer always knows the state the next edit builds on. Neither the project nor its
    /// history changes.
    pub fn observe_edits(&mut self, observer: Option<Arc<dyn edits::EditObserver>>) {
        if let (Some(observer), Some(project)) = (&observer, &self.project) {
            observer.opened(project.clone());
        }
        self.observer = observer;
    }

    /// Adopt a validated project as a new history root. Advance past its highest stored ID
    /// so old revision checks fail and newly created objects cannot reuse loaded IDs. Record the
    /// new root revision even when reopening the same snapshot, so views can reset local state.
    /// A sheet projection is normalized to the first sheet without changing authored documents.
    /// Restoring this live project's older content retains its adopted allocation watermark.
    pub fn open_snapshot(&mut self, project: Arc<Project>) {
        let project = self.retain_allocation_watermark(project);
        let highest = project.highest_id();
        let project = if project.sheet_index == 0 { project } else { Arc::new(Project { sheet_index: 0, ..Project::clone(&project) }) };
        self.install_open(PreparedOpen { project, highest });
    }

    /// Install a worker-prepared opening without replacing an existing project or its watermark.
    /// Retain the session's monotonic revision, observer, libraries and runtime identity.
    pub fn open_prepared_if_empty(&mut self, prepared: PreparedOpen) -> bool {
        if self.project.is_some() {
            return false;
        }
        self.install_open(prepared);
        true
    }

    /// Install the prepared project and reset session-local history and caches.
    fn install_open(&mut self, PreparedOpen { project, highest }: PreparedOpen) {
        self.clearance_cache = std::sync::Mutex::new(None);
        self.update_plan = None;
        self.setup_preview = None;
        self.annotation_preview = None;
        self.adoption_preview = None;
        self.erc = None;
        self.revision = self.revision.max(highest) + 1;
        self.history_root_revision = self.revision;
        self.project_replaced = false;
        self.inspection_opening = OnceLock::new();
        self.inspection_summary_cache = std::sync::Mutex::new(None);
        self.project = Some(project);
        self.undo.clear();
        self.redo.clear();
        self.local_history_step = None;
        if let (Some(observer), Some(project)) = (&self.observer, &self.project) {
            observer.replaced(project.clone());
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Warnings from the edit that published the current revision: one for each model it newly
    /// pins in Embed whose bytes it could not embed, with the reason. Empty after any later change.
    pub fn model_notices(&self) -> &[Value] {
        if self.model_notices.0 == self.revision { &self.model_notices.1 } else { &[] }
    }

    /// Unload the current project, retiring its history and revision-bound work while retaining
    /// the session's scope and library catalog. The host owns any save decision before calling.
    pub fn close_project(&mut self) {
        if self.project.take().is_none() {
            return;
        }
        self.revision += 1;
        self.history_root_revision = self.revision;
        self.project_replaced = false;
        self.undo.clear();
        self.redo.clear();
        self.local_history_step = None;
        self.clearance_cache = std::sync::Mutex::new(None);
        self.inspection_opening = OnceLock::new();
        self.inspection_summary_cache = std::sync::Mutex::new(None);
        self.update_plan = None;
        self.setup_preview = None;
        self.annotation_preview = None;
        self.adoption_preview = None;
        self.erc = None;
    }

    /// Adopt the name, storage layout and occurrence IDs of a completed save. Advance the
    /// revision and discard retained ERC only if adoption changes current electrical names.
    /// New names apply only to snapshots still bearing the
    /// captured name. Storage adoption remains across Undo, preserves each snapshot's board
    /// identity/absence and retains a later root/folder choice made since the save began.
    /// Later created sheets retain their inspected compatibility IDs through occurrence adoption.
    /// A saved claim on the `comments` folder also remains across Undo.
    /// The captured snapshot is replaced by the saved Arc so dirty-state comparisons stay valid.
    /// When both Arcs are already the same, only other history snapshots may need adoption.
    /// If anything changes, the edit observer is told the current project as a new root.
    pub fn adopt_saved_metadata(&mut self, original: &Arc<Project>, saved: &Arc<Project>) -> bool {
        if !saved.same_document(original) {
            return false;
        }
        let prior = self.snapshot();
        let mut changed = false;
        for slot in std::iter::once(&mut self.project).chain(self.undo.iter_mut().chain(self.redo.iter_mut()).filter_map(HistoryEntry::project_mut)) {
            let Some(project) = slot.as_mut() else { continue };
            if !project.same_document(original) {
                continue;
            }
            if Arc::ptr_eq(project, original) {
                if !Arc::ptr_eq(project, saved) {
                    *project = saved.clone();
                    changed = true;
                }
                continue;
            }
            let mut next = Project::clone(project);
            let occurrences_adopted = next.adopt_occurrence_metadata(saved);
            if project.name == original.name
                && let Ok(renamed) = next.with_checked_name(saved.name.clone(), self.revision)
            {
                next = renamed;
            }
            if let Some(saved_layout) = &saved.layout {
                if next.layout.is_none() {
                    next.layout = Some(persistence::layout::Layout { root: saved_layout.root.clone(), folder: None });
                    next.refresh_board_folder();
                    if next.board_target() == saved.board_target()
                        && let Some(layout) = &mut next.layout
                    {
                        layout.folder = saved_layout.folder.clone();
                    }
                } else if next.layout_root() == original.layout_root()
                    && let Some(layout) = &mut next.layout
                {
                    layout.root = saved_layout.root.clone();
                    if project.board_target() == saved.board_target() && original.layout.as_ref().is_some_and(|old| old.folder == layout.folder) {
                        layout.folder = saved_layout.folder.clone();
                    }
                }
                next.numeric_id_high_water = Some(next.allocation_high_water().max(saved.allocation_high_water()));
            }
            next.owns_comments |= saved.owns_comments;
            if occurrences_adopted
                || next.owns_comments != project.owns_comments
                || next.name != project.name
                || next.layout != project.layout
                || next.numeric_id_high_water != project.numeric_id_high_water
            {
                *project = Arc::new(next);
                changed = true;
            }
        }
        if changed {
            self.recount_history_bytes();
            self.inspection_opening = OnceLock::new();
            self.inspection_summary_cache = std::sync::Mutex::new(None);
            if prior
                .as_ref()
                .zip(self.project.as_ref())
                .is_some_and(|(before, after)| !Arc::ptr_eq(before, after) && before.electrical_names_change(after))
            {
                self.revision += 1;
                self.erc = None;
            }
            self.update_plan = None;
            if self.board_setup_preview().is_none() {
                self.setup_preview = None;
            }
            // The adopted metadata is saved data, so it is a new base rather than an edit.
            self.report_opened();
        }
        changed
    }

    /// Retain the existing save-name API while sharing completed-save metadata adoption.
    pub fn adopt_saved_name(&mut self, original: &Arc<Project>, saved: &Arc<Project>) -> bool {
        self.adopt_saved_metadata(original, saved)
    }

    /// Return the runtime revision at which a file replaced the history root, or zero before
    /// the first open. Reopening even the same snapshot changes this value; edits and undo do not.
    pub fn history_root_revision(&self) -> u64 {
        self.history_root_revision
    }

    /// Whether a whole-project replacement is in effect at the current snapshot.
    ///
    /// `project.new` and the import commands mark the snapshot they publish even when a
    /// deterministic import regenerates the same project ID as the opened project. Hosts that
    /// bind a save location to an opened file use this to distinguish a replacement from an edit
    /// and require Save As instead. Undo and Redo restore the flag recorded with each snapshot:
    /// undoing a replacement back to an edit of the opened project reports false again so the host
    /// can recheck that project's ID and disk baseline, while redoing it reports true.
    pub fn project_was_replaced(&self) -> bool {
        self.project_replaced
    }

    /// Whether the next Undo restores an authored snapshot rather than a host-local edit.
    /// Local edits do not change the revision, so a host offering Undo for one authored edit
    /// checks both this and the revision.
    pub fn next_undo_is_authored(&self) -> bool {
        matches!(self.undo.last(), Some(HistoryEntry::Project(..)))
    }

    /// Whether the command can run now, for greying out a menu item. Setup initialization
    /// requires an unconfigured board; populated boards require explicit pad-resolution consent
    /// at execution. Setup edits require existing setup. Sheet creation stops at the sheet limit
    /// and deletion retains one sheet. Package assignment needs only a project; physical
    /// placement and setup still need a board. Unknown IDs are unavailable.
    pub fn available(&self, id: &str) -> bool {
        // Comparing files needs no project; the comparison itself refuses `"open"` without one.
        if matches!(id, clipboard_text::LABELS | clipboard_text::OUTLINE | sheets::page::LIST_TEMPLATES | netlist::COMPARE_NETLIST | rule_set::DIFF) {
            return true;
        }
        if board::relations::commands::handles(id) {
            return self.relation_available(id);
        }
        if id == board::identity::CREATE_BOARD {
            return self.project.as_ref().is_some_and(|project| project.board_target().is_none());
        }
        if ((id.starts_with("pcb.") && id != ASSIGN_FOOTPRINT) || id == library::sources::PREVIEW_FOOTPRINT_REVISION)
            && !self.project.as_ref().is_some_and(|project| project.board_target().is_some())
        {
            return false;
        }
        match id {
            library::sources::LOAD
            | library::sources::REMOVE
            | library::sources::LIST
            | library::sources::SEARCH
            | library::sources::RESOLVE_PART
            | library::sources::PART_PIN_MAP
            | library::sources::REVIEW_PACKAGE_MAP
            | library::sources::READ_SYMBOL
            | library::sources::PARSE_QUANTITY
            | library::sources::COMPARE_PARTS
            | library::sources::PREPARE_PART_PUBLICATION
            | library::sources::PREPARE_PUBLICATION
            | library::sources::PREPARE_CATEGORY_PUBLICATION
            | library::sources::PREPARE_MODEL_IMPORT
            | library::sources::PREVIEW_PIN_REMAP
            | library::sources::PREVIEW_PIN_TABLE
            | library::sources::GENERATE_SYMBOL_FROM_PIN_TABLE
            | library::sources::CHECK_LAND_PATTERN_DEVIATION
            | library::sources::GENERATE_LAND_PATTERN_FOOTPRINT
            | library::sources::PREVIEW_BSDL
            | library::sources::LAND_PATTERN_PRESETS
            | library::check::CHECK
            | library::sources::lifecycle::LOOKUP => true,
            "project.new" => true,
            kicad_import::IMPORT | altium_import::IMPORT | easyeda_import::IMPORT => true,
            sheets::CREATE_SHEET => self.project.as_ref().is_some_and(|p| p.sheets.len() < sheets::MAX_SHEETS),
            sheets::DELETE_SHEET => self.project.as_ref().is_some_and(|p| p.sheets.len() > 1),
            net_labels::ADD
            | net_labels::SET
            | net_labels::DELETE
            | sheet_text::ADD
            | sheet_text::SET
            | sheet_text::DELETE
            | sheet_graphics::ADD
            | sheet_graphics::SET
            | sheet_graphics::DELETE
            | buses::DRAW
            | buses::SET
            | buses::DELETE
            | buses::PLACE_ENTRY
            | buses::SET_ENTRY
            | buses::DELETE_ENTRY
            | buses::INSPECT
            | schematic::sheet_inspect::INSPECT_SHEET
            | hierarchy::CREATE_CHILD
            | hierarchy::PLACE_SHEET
            | hierarchy::RESIZE_SHEET
            | hierarchy::MOVE_SHEET
            | hierarchy::MOVE_SHEET_PIN
            | hierarchy::REMOVE_SHEET
            | hierarchy::ADD_LABEL
            | hierarchy::EDIT_LABEL
            | hierarchy::DELETE_LABEL
            | sheets::RENAME_SHEET
            | sheets::page::SET_PAGE
            | sheets::page::SET_TEMPLATE
            | simulation_setup::SET_SETUP
            | parameters::SET
            | parameters::LIST
            | parameters::RESOLVE
            | "project.rename"
            | netlist::EXPORT_NETLIST
            | library::sources::AVAILABLE_REVISIONS
            | library::sources::PREVIEW_ADOPTION
            | library::sources::APPLY_ADOPTION
            | library::sources::SAVE_PROJECT_ITEM
            | library::sources::WHERE_USED
            | library::sources::PREVIEW_FOOTPRINT_REVISION
            | library::sources::lifecycle::ADOPT
            | library::sources::lifecycle::INSPECT
            | review_comments::ADD
            | review_comments::REPLY
            | review_comments::SET_RESOLVED
            | review_comments::DELETE
            | review_comments::LIST
            | library::sources::PREVIEW_LOCAL_FOOTPRINT
            | library::sources::APPLY_LOCAL_FOOTPRINT
            | library::sources::PREVIEW_LOCAL_SYMBOL
            | library::sources::APPLY_LOCAL_SYMBOL
            | pin_functions::SET
            | decoupling::EDIT
            | decoupling::INSPECT
            | erc::voltage_rating::SET
            | erc::voltage_rating::INSPECT
            | erc::waivers::WAIVE
            | erc::waivers::REMOVE
            | no_connect::SET
            | no_connect::CHECK
            | erc::RUN
            | erc::REPORT
            | erc::power_tree::POWER_TREE
            | schematic::overlaps::CHECK
            | net_classes::CREATE
            | net_classes::UPDATE
            | net_classes::REMOVE
            | net_classes::INSPECT
            | net_classes::RESOLVE
            | directives::SET
            | design_rules::CREATE
            | design_rules::UPDATE
            | design_rules::REMOVE
            | design_rules::INSPECT
            | design_rules::KINDS
            | nets::CREATE_PAIR
            | nets::UPDATE_PAIR
            | nets::REMOVE_PAIR
            | nets::PROPOSE_PAIRS
            | nets::SET_CLASSES
            | nets::SET_CLASSES_BULK
            | nets::INSPECT_CLASSES
            | nets::FIND_CLASS_CANDIDATES
            | nets::intent::SET
            | nets::intent::INSPECT
            | nets::SHEET_OVERVIEW
            | page_references::SET
            | page_references::LIST
            | schematic_pdf::EXPORT_PDF
            | easyeda_export::EXPORT_SCHEMATIC
            | net_labels::bus::INSPECT
            | nets::SET_APPEARANCE
            | nets::SET_PROPERTIES
            | nets::INSPECT_APPEARANCE
            | part_groups::CREATE
            | part_groups::UPDATE
            | part_groups::REMOVE
            | part_groups::INSPECT
            | part_groups::SET_GROUPS
            | part_groups::SET_GROUPS_BULK
            | part_groups::INSPECT_GROUPS
            | part_groups::FIND_GROUP_CANDIDATES
            | nets::PROMOTE
            | nets::RESOLVE_AMBIGUITY
            | PLACE_RESISTOR
            | PLACE_SYMBOL
            | PLACE_UNIT
            | COMPLETE_PACKAGES
            | schematic::swap_units::SWAP_UNITS
            | part_instances::PLACE_PART
            | part_instances::SET_PART
            | part_instances::SET_FIELDS
            | part_instances::INSPECT_FIELDS
            | CONNECT_PINS
            | MOVE_SYMBOL
            | ROTATE_SYMBOL
            | MIRROR_SYMBOL
            | DELETE_SYMBOL
            | SET_SYMBOL_FIELDS
            | annotation::PREVIEW
            | annotation::APPLY
            | sheet_split::PREVIEW
            | sheet_split::SPLIT
            | sheet_split::PREVIEW_MERGE
            | sheet_split::MERGE
            | wire::cleanup::PREVIEW
            | wire::cleanup::CLEAN_UP
            | wire::lock::SET_WIRES_LOCKED
            | PLACE_FOOTPRINT
            | ASSIGN_FOOTPRINT
            | INITIALIZE_UPDATE_BASELINE
            | PREVIEW_UPDATE
            | PREVIEW_REFERENCE_RENAME
            | PREVIEW_REFERENCE_RENUMBER
            | APPLY_REFERENCE_RENAME
            | APPLY_UPDATE
            | SET_REMOVAL_LIMIT
            | APPLY_FOOTPRINT_REVISION
            | APPLY_FOOTPRINT_REVISIONS
            | CANCEL_UPDATE
            | PLACE_ASSIGNED_FOOTPRINT
            | PLACE_ASSIGNED_FOOTPRINTS
            | board::padstack::SET_PAD_PROPERTIES
            | SET_FOOTPRINT_TRANSFORM
            | PLACE_NEAR_PAD
            | ARRANGE_ON_CIRCLE
            | PLACE_FOOTPRINT_ARRAY
            | SET_FOOTPRINT_REFERENCE_OFFSET
            | SET_FOOTPRINT_REFERENCE_TEXT
            | SET_FOOTPRINT_REFERENCE_SETTINGS
            | TIDY_FOOTPRINT_REFERENCES
            | DELETE_FOOTPRINTS
            | SET_RULES
            | SET_PLACEMENT_ORIGIN
            | board::arc::SET_ARCS
            | board::arc::TRANSFORM_ARCS
            | board::round_corners::ROUND_CORNERS
            | board::teardrop::EDIT_TEARDROPS
            | SET_ASSEMBLY_PROFILE
            | SET_OUTPUT_RECIPE
            | CREATE_VARIANT
            | RENAME_VARIANT
            | SET_VARIANT_POPULATION
            | SET_VARIANT_OVERRIDES
            | SET_VARIANT_SUBSTITUTION
            | DELETE_VARIANT
            | INSPECT_VARIANTS
            | part_instances::model_storage::SET_MODEL_STORAGE
            | BOM
            | EXPORT_BOM
            | EXPORT_VARIANT_MATRIX
            | CHECK_BOM
            | COMPARE_BOM
            | PREVIEW_ASSEMBLY_PROFILE
            | ADOPT_ASSEMBLY_PROFILE
            | SET_SILKSCREEN
            | board::zones::ADD_ZONE
            | board::zones::SET_ZONE
            | board::zones::DELETE_ZONES
            | board::zones::reshape::SPLIT_ZONE
            | board::zones::reshape::MERGE_ZONES
            | board::zones::reshape::SUBTRACT_FROM_ZONE
            | board::zones::reshape::COPY_ZONE
            | ADD_DRAWING
            | SET_DRAWING
            | DELETE_DRAWING
            | EDIT_OUTLINE_CORNERS
            | board::artwork_import::IMPORT_ARTWORK
            | SET_OUTLINE_DIMENSION
            | SET_OUTLINE_FROM_DRAWINGS
            | ALIGN_FOOTPRINTS
            | SWAP_FOOTPRINTS
            | COPY_BLOCK_LAYOUT
            | CHECK_DESIGN
            | CHECK_ASSEMBLY
            | CHECK_HEIGHTS
            | board::drc::capability::CHECK_CAPABILITY
            | REFILL_ZONES
            | UNFILL_ZONES
            | board::fill::INSPECT_FILL
            | board::census::CENSUS
            | board::plane_zone::PREVIEW_PLANE_ZONE
            | board::plane_zone::APPLY_PLANE_ZONE
            | board::replication::MATCH_BLOCK_TARGETS
            | board::class_rules::ROUTE_RULES
            | board::connectivity_selection::RESOLVE
            | board::preroute::PREROUTE_CHECK
            | board::impedance::CALCULATE_IMPEDANCE
            | board::via_nets::INSPECT_VIA_CONTACTS
            | board::circular_guide::INSPECT_GUIDES
            | board::region::INSPECT_REGION
            | board::matching_objects::FIND_MATCHING
            | board::bus_selection::RESOLVE_BUS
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
            | EXPORT_FABRICATION
            | EXPORT_TEST_POINT_PLOT
            | EXPORT_TEST_POINTS
            | INSPECT_PAD_OPENINGS
            | EXPORT_ASSEMBLY
            | board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING
            | board::dxf::EXPORT_DXF
            | board::fabrication::drawing::EXPORT_FABRICATION_DRAWING
            | netlist::EXPORT_BOARD_NETLIST
            | board::specctra::EXPORT_SPECCTRA_DSN
            | board::easyeda_export::EXPORT_EASYEDA_PRO
            | board::idf::EXPORT_IDF
            | board::fabrication::ipc2581::EXPORT_IPC2581
            | board::fabrication::review::connectivity::CHECK_CONNECTIVITY
            | CHECK_OUTPUT_ORIGINS
            | ADD_TRACKS
            | ADD_VIA
            | ADD_VIA_ARRAY
            | MOVE_TRACKS
            | RESHAPE_TRACKS
            | REPLACE_TRACK_PATH
            | STRAIGHTEN_TRACKS
            | WIDEN_NECKS
            | TUNE_TRACK_LENGTH
            | TUNE_PAIR_LENGTH
            | PROPOSE_PARALLEL_RUN_FIX
            | ROUTE_PAIR
            | ROUTE_BUNDLE
            | board::radius_route::ROUTE_RADIUS
            | board::circular_guide::ROUTE_GUIDE
            | MERGE_TRACKS
            | GLOSS_TRACKS
            | RETRACE_TRACKS
            | SET_TRACK_WIDTH
            | SET_PROPERTY
            | SET_VIA_NET
            | SET_VIA_SIZE
            | SET_VIA_SPAN
            | DELETE_TRACKS
            | UNROUTE_CONNECTION
            | UNROUTE_PART
            | ESCAPE_PADS
            | FANOUT_PADS
            | SET_COPPER_LOCKED
            | SET_TEST_POINT
            | CHOOSE_TEST_POINTS
            | SET_VIA_STITCH_GROUP
            | REMOVE_STITCH_GROUP
            | SET_VIA_PROTECTION
            | STITCH_ZONES
            | FENCE_ROUTE
            | board::drc::waivers::WAIVE_FINDING
            | board::drc::waivers::REMOVE_WAIVER
            | DRAW_WIRE
            | DELETE_WIRE
            | SLICE_WIRE
            | JOIN_WIRES
            | schematic::place_fields::PLACE_FIELDS
            | schematic::replace_text::REPLACE_TEXT
            | schematic::label_pins::LABEL_PINS
            | wire::route::ROUTE_WIRE
            | BREAK_WIRE
            | DELETE_WIRE_SEGMENT
            | INSPECT_JUNCTION
            | DETACH_JUNCTION_BRANCH
            | MOVE_WIRE_SEGMENT
            | MOVE_WIRE_CORNER
            | MOVE_JUNCTION
            | ATTACH_JUNCTION
            | HEAL_WIRES
            | MOVE_ITEMS
            | MIRROR_ITEMS
            | ROTATE_ITEMS
            | clipboard::blocks::CAPTURE
            | clipboard::blocks::INSERT
            | schematic::align::ALIGN_SYMBOLS
            | schematic::align::DISTRIBUTE_SYMBOLS
            | clipboard::COPY
            | clipboard::CUT
            | clipboard::PASTE
            | board::clipboard::COPY
            | board::clipboard::CUT
            | board::clipboard::PASTE
            | board::movement::MOVE_ITEMS
            | board::clipboard::DELETE
            | board::matching_groups::CREATE
            | board::matching_groups::UPDATE
            | board::matching_groups::REMOVE
            | board::matching_groups::INSPECT
            | DELETE_ITEMS => self.project.is_some(),
            // Lengths are routed on a board, so a schematic-only project has no report.
            board::matching_groups::report::REPORT
            // A rule set belongs to one board as well.
            | rule_set::EXPORT
            | rule_set::EXPORT_TEMPLATE
            | rule_set::PREVIEW
            | rule_set::IMPORT
            | rule_set::EXPORT_CSV
            | rule_set::PREVIEW_CSV
            | rule_set::IMPORT_CSV => self.project.as_ref().is_some_and(|p| p.board_target().is_some()),
            INITIALIZE_BOARD_SETUP => self.project.as_ref().is_some_and(|p| p.board.setup.is_none()),
            SET_BOARD_SETUP | PREVIEW_BOARD_SETUP | INSPECT_LAYER_GROUPS | EXPORT_STACKUP_IPC2581 | PREVIEW_STACKUP_IPC2581 => {
                self.project.as_ref().is_some_and(|p| p.board.setup.is_some())
            }
            CANCEL_BOARD_SETUP_PREVIEW => self.board_setup_preview().is_some(),
            "edit.undo" => !self.undo.is_empty(),
            "edit.redo" => !self.redo.is_empty(),
            _ => false,
        }
    }

    /// Return the current project, scope, revision, and undo and redo availability as JSON.
    /// Each schematic wire reports explicit component/junction/interface endpoints, authored `bends`, and
    /// its drawn `path`: every corner from end to end in nanometres, so a point on any leg can be
    /// chosen for the commands that take one.
    /// The schematic's `junctions` list provides endpoint IDs and positions; its `netlist`
    /// groups connected terminals and junctions, including junction-only nets, and lists
    /// terminals without a wire as `unconnected`. `sheets` reports ordered sheet identities,
    /// display names, relative document paths and per-sheet schematic inspection. The legacy
    /// top-level schematic is populated only for a single-sheet project. Sheet entries include
    /// their parent UUID; project `netlist` follows the complete parent/child electrical graph.
    /// Project `footprint_assignments` include schematic-only choices with a null board and
    /// placed/unplaced status. Existing board assignments remain projected under `board`.
    /// `footprint_catalog` lists exact
    /// available revisions with pad identities and provenance, without duplicating drawing data.
    /// A configured board also reports setup and laminate thickness (null when unspecified).
    /// Each board's `file` is its registered project-relative physical document path, including
    /// any selected layout-root prefix; flat historical snapshots retain `board.json` until Save.
    /// `sheet_instances` reports the shared circuit use and every sheet's occurrence/parent slot;
    /// inspecting a legacy snapshot derives compatibility IDs without adopting save metadata.
    /// A nonempty `net_registry` reports current IDs and decisions separately, without promotion.
    /// Each board's `rules` contains nullable saved `authored` intent and `effective` values
    /// with per-property provenance; inspecting these fields never authors defaults.
    /// Each board's `placement_origin` reports the saved origin and the resolved one outputs
    /// use, or null when an outline-attached origin has no outline to attach to.
    /// Project inspection includes its UUID for qualified queries and pinned profiles;
    /// each board lists its exact adopted revisions. Authored recipes appear only when present.
    /// With host-injected supply fixtures, native components report their exact selected
    /// orderable's synthetic `supply_snapshot` (null when there is no observation).
    /// The board's `footprint_outline` contains footprint-owned paths projected into board
    /// coordinates. Editable board drawings and the assembled fabrication profile are separate.
    /// A board with matching groups lists them under `matching_groups`, as
    /// `matching_groups.inspect` reports them; the key is absent otherwise. A project without a
    /// board lists them under its own `matching_groups`.
    /// Each board's `tracks`, `arcs` and `vias` report their resolved `net`, `net_status` and
    /// `connected_to_pad` from one shared copper island pass; see `BoardView::inspect_routed`.
    /// Placed footprints appear under the `project.board` compatibility view; see
    /// [`Self::inspect_projected`] for the board-addressed `project.boards[]` view.
    pub fn inspect(&self) -> Value {
        self.inspect_projected(board::projection::BoardProjection::default())
    }

    /// Inspect as [`Self::inspect`], placing footprints as `projection` selects: under
    /// `project.board` (the default), under each `project.boards[]` entry without the
    /// compatibility copy, or under both. Every other field is the same for each projection.
    pub fn inspect_projected(&self, projection: board::projection::BoardProjection) -> Value {
        self.inspect_with_prepared_vias(projection, None)
    }

    /// Inspect as [`Self::inspect_projected`]; with `effective_fields`, each sheet's symbols also
    /// report their drawn fields (see [`Project::add_effective_fields`]).
    pub fn inspect_with(&self, projection: board::projection::BoardProjection, effective_fields: bool) -> Value {
        let mut inspection = self.inspect_projected(projection);
        if let (true, Some(p)) = (effective_fields, self.project.as_ref()) {
            let sheets = &mut inspection["project"]["sheets"];
            for (index, sheet) in p.sheets().enumerate() {
                if let Some(sheet) = p.for_sheet(sheet.target) {
                    sheet.add_effective_fields(&mut sheets[index]["schematic"]);
                }
            }
            p.add_effective_fields(&mut inspection["project"]["schematic"]);
        }
        inspection
    }

    /// Use already inspected vias only for their matching committed board; all other fields
    /// still describe the current session, including revision, history and pending board updates.
    fn inspect_with_prepared_vias(
        &self,
        projection: board::projection::BoardProjection,
        prepared: Option<(board::view::BoardTarget, board::via_nets::RoutedInspection)>,
    ) -> Value {
        let mut prepared = prepared;
        let project = self.project.as_ref().map(|p| {
            let mut inspected = json!({
                "id": p.id(),
                "name": p.name,
                "assembly_profiles":p.assembly_profiles(),
                "design_rules":p.design_rules(),
                "schematic_directives":p.schematic_directives(),
                "directives_needing_review":p.schematic_directives().iter().filter(|d| d.needs_review(p)).map(|d| d.id).collect::<Vec<_>>(),
                "boards": p.boards().map(|board| {
                    let routed = prepared.take_if(|(target, _)| *target == board.target).map_or_else(|| board.inspect_routed(), |(_, routed)| routed);
                    let mut value = json!({"id":board.target.board, "name":board.name(), "file":p.board_document_path(), "layers":board.layers(), "drawings":board.drawings(), "footprint_outline":board.footprint_outline().collect::<Vec<_>>(), "zones":p.inspect_zones(), "reference_intent":board.reference_intent(), "reference_bindings_needing_review":board.reference_bindings_needing_review().map(|(binding,state)| json!({"binding":binding,"state":state.as_str()})).collect::<Vec<_>>(), "pour_keepouts":board.pour_keepouts(), "tracks":routed.tracks, "arcs":routed.arcs, "teardrops":board.teardrops(), "geometry_supported":board.require_linear_copper().is_ok(), "vias":routed.vias, "via_protection":{"default":board.via_protection_default()}, "rules":{"authored":board.authored_rules(),"effective":board.effective_rules()}, "placement_origin":{"authored":board.authored_placement_origin(),"effective":board.placement_origin().ok()}, "assembly_profiles":board.assembly_profiles()});
                    let groups = board.inspect_matching_groups();
                    if !groups.is_empty() { value["matching_groups"] = json!(groups); }
                    if board.keeps_layout() { value["dimension_follow"] = json!(board::relations::Follow::KeepLayout); }
                    if projection.in_boards() { value["footprints"] = json!(crate::board::projection::placed_footprints(p)); }
                    value
                }).collect::<Vec<_>>(),
                "sheets": p.sheets().map(|sheet| json!({"id":sheet.target.sheet, "name":sheet.name, "parent":p.parent_sheet(sheet.target).map(|s|s.id()), "file":format!("sheets/{}.json",sheet.target.sheet), "page":p.for_sheet(sheet.target).and_then(|sheet|sheet.page()).map(sheets::page::Page::inspect), "schematic":p.for_sheet(sheet.target).map(|sheet|sheet.inspect_schematic())})).collect::<Vec<_>>(),
                "netlist":p.electrical_connectivity().inspect(),
                "components": p.components.values().map(|part| {
                    let mut value = part.inspect();
                    if let Some(choices) = p.pin_functions.owner(part.ordinal) { value["pin_functions"] = json!(choices); }
                    if self.supply_fixtures_enabled() && let Some(selection) = &part.part {
                        let reference = selection.manufacturer.as_ref().map(|record| record.reference());
                        value["supply_snapshot"] = json!(reference.as_ref().and_then(|key| self.supply_fixture(key)));
                        if reference.as_ref().is_some_and(|key| self.supply_refresh_expired(key)) {
                            value["supply_refresh_failed"] = json!(true);
                        }
                    }
                    value
                }).collect::<Vec<_>>(),
                "sheet_instances": p.occurrence_instances(),
                "footprint_assignments": p.footprint_assignments(),
                "schematic": if p.sheets.len()==1 {p.inspect_schematic()} else {Value::Null},
            });
            if !p.net_classes.definitions.is_empty() { inspected["net_classes"] = json!(p.net_classes()); }
            if !p.model_storage.is_default() { inspected["model_storage"] = p.model_storage.inspect(); }
            if let Some(settings) = p.page_reference_settings { inspected["page_references"] = json!(settings); }
            if !p.decoupling.is_empty() { inspected["decoupling"] = json!(p.decoupling()); }
            if !p.rating_rules.is_empty() { inspected["rating_rules"] = json!(p.rating_rules); }
            if !p.erc_waivers.is_empty() { inspected["erc_waivers"] = json!(p.erc_waivers); }
            if !p.schematic_matching_groups().is_empty() { inspected["matching_groups"] = json!(p.inspect_matching_groups()); }
            if !p.part_groups.groups.is_empty() { inspected["part_groups"] = json!(p.part_groups()); }
            if !p.output_recipes().is_empty() { inspected["output_recipes"] = json!(p.output_recipes()); }
            if !p.simulation_setups.is_empty() { inspected["simulation_setups"] = json!(p.simulation_setups.as_ref()); }
            if !p.review_comments.is_empty() {
                let resolved = p.review_comments.values().filter(|comment| comment.resolved).count();
                inspected["review_comments"] = json!({"open":p.review_comments.len() - resolved,"resolved":resolved});
            }
            let duplicates = p.duplicate_references();
            if !duplicates.is_empty() { inspected["duplicate_references"] = json!(duplicates); }
            if !p.net_registry.records.is_empty() {
                inspected["net_registry"]=match p.inspect_net_registry() {
                    Ok(registry)=>registry,
                    Err(error)=>json!({"error":error}),
                };
            }
            if p.board.baseline.is_some() || !p.board.assignments.is_empty() || p.board.setup.is_some() || p.board.silkscreen.is_some() || p.board.outline.is_some() || p.board.drawings.is_some() || !p.board.footprints().is_empty() {
                inspected["board"] = json!({"id":p.board_target().map(|target|target.board)});
                if projection.in_compatibility() { inspected["board"]["footprints"] = json!(crate::board::projection::placed_footprints(p)); }
                inspected["board"]["assignments"] = json!(p.footprint_assignments());
                if let Some(board) = p.board_target().and_then(|target|p.board_view(target)) {
                    inspected["board"]["netlist"] = board.inspect_netlist();
                }
                inspected["board"]["silkscreen"] = json!(p.board.silkscreen.unwrap_or_default());
                inspected["board"]["outline"] = json!(p.board.outline);
                if let Some(baseline) = &p.board.baseline {
                    inspected["board"]["accepted_baseline"] = json!({"source":baseline.source,"component_count":baseline.components.len(),"net_count":baseline.nets.len(),"net_names_pending":p.board_target().and_then(|target|p.board_view(target)).is_some_and(|board|board.net_names_pending())});
                    inspected["board"]["pending_removals"] = json!(baseline.components.keys().filter(|id| !p.component_is_board_eligible(**id)).map(|id| format!("component-{id}")).collect::<Vec<_>>());
                }
                if !p.board.definitions.is_empty() {
                    inspected["board"]["definitions"] = json!(p.board.definitions.values().map(Arc::as_ref).collect::<Vec<_>>());
                }
                if let Some(setup) = &p.board.setup {
                    inspected["board"]["setup"] = json!(setup);
                    inspected["board"]["laminate_thickness_nm"] = json!(setup.laminate_thickness_nm());
                }
            }
            inspected
        });
        let mut inspection = json!({
            "project": project,
            "footprint_catalog": self.project.as_ref().map(|p| p.inspect_footprint_catalog()),
            "revision": self.revision,
            "scope": self.scope.as_str(),
            "can_undo": !self.undo.is_empty(),
            "can_redo": !self.redo.is_empty(),
        });
        if let Some(preview) = self.board_update_summary() {
            inspection["board_update_preview"] = preview;
        }
        inspection
    }

    /// Run a shared command. Document edits normally answer [`Self::inspect`]; footprint moves
    /// add bounded `dragged_tracks` and `courtyard_overlaps` reports to it, and their dry runs
    /// answer the revision and those reports alone. Schematic moves and transforms add a bounded
    /// `net_changes` report (see [`schematic::net_changes`]); their dry runs answer the
    /// revision, `dry_run: true` and that report alone. Wire drawing adds `wire_changes` (see
    /// [`wire::WireChanges`]), and creating board commands add the IDs they created. Circular
    /// record replacement, track merging and track glossing return their full authored diff. `pcb.transform_arc_tracks`
    /// returns `arc_tracks.before` and `arc_tracks.after`; a dry run returns that diff without publishing an edit.
    /// `pcb.round_track_corners` returns its `round_track_corners` report, with new arc IDs only when applied.
    /// With `remove_loops` or `dry_run`, `pcb.add_tracks` returns its authored diff and the IDs
    /// created on apply. Library queries return catalog data and board-update preview returns its bounded
    /// review report. Queries never change authored project state or history.
    /// Removal previews collect authored references once, checking the source and replacement
    /// but not simulating eventual edit validation.
    /// Assignment `dry_run` previews return before/after membership sets without publishing an edit.
    /// Fabrication queries generate their file data once, after shared command validation.
    /// Board copy and cut return clipboard text bounded by the shared clipboard limit.
    /// Board creation adds a `next` field naming `pcb.initialize_board_setup` while the new
    /// board has no setup. Wire cleanup adds `wire_cleanup.obstructed`, the selected wires
    /// still through or along a symbol body or over a pin after the cleanup, and
    /// `wire_cleanup.skipped_locked_wires`, the selected locked wires it left as drawn.
    /// `schematic.place_part` adds `placed_part`, naming the new part and each placed unit's symbol ID.
    /// The schematic commands that create an object name it:
    /// `schematic.create_sheet` adds `sheet_id` and `sheet_symbol_id`,
    /// `schematic.add_hierarchical_label` adds `label_id`, `schematic.place_text` adds `text_id`
    /// and `schematic.place_symbol` adds `symbol_id`.
    /// `pcb.apply_update` adds `board_update_result`: `complete` when no preview change is left
    /// pending, and `remaining_changes`, the preview rows left blocked or excluded.
    /// An edit that leaves a named net connected but without any label or power symbol adds
    /// `net_names_lost`.
    /// `schematic.place_symbol`, `schematic.place_part`, `schematic.place_unit` and `schematic.place_resistor`
    /// add `off_sheet`, with the paper's corners, when the symbol's center is outside the paper of the
    /// sheet they addressed; the placement is kept.
    /// Authorized symbol-field dry runs, annotation and split previews, and track dry runs return proposals or diffs without
    /// publishing edits. Failed commands leave the project intact. Scope refusals precede
    /// validation; otherwise a stale `expected_revision` is reported first unless the command
    /// returns a stale query outcome, as `pcb.plan_route` does.
    pub fn execute(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        self.execute_with_inspector(id, params, Self::inspect)
    }

    /// Run a command as [`Self::execute`] does, building any post-edit project inspection through
    /// `inspect` so native callers can time inspection separately without introducing a clock in
    /// the engine crate.
    /// A reply to an edit that left a named net connected but unnamed carries `net_names_lost`
    /// (see [`Self::take_net_names_lost`]), and a reply to a creating schematic command names the
    /// new object, as in `execute`.
    pub fn execute_with_inspector(&mut self, id: &str, params: &Value, inspect: impl FnMut(&Self) -> Value) -> Result<Value, CommandError> {
        self.net_names_lost.clear();
        self.created = None;
        let mut reply = self.route_execute(id, params, inspect)?;
        self.attach_net_names_lost(&mut reply);
        self.attach_created(&mut reply);
        self.attach_off_sheet(id, params, &mut reply);
        Ok(reply)
    }

    /// Route a command for [`Self::execute_with_inspector`], which adds `net_names_lost`.
    fn route_execute(&mut self, id: &str, params: &Value, mut inspect: impl FnMut(&Self) -> Value) -> Result<Value, CommandError> {
        self.authorize_command(id)?;
        if board::relations::commands::handles(id) {
            return self.relation_command(id, params, usize::MAX);
        }
        self.refuse_stale(id, params)?;
        if matches!(id, board::arc::SET_ARCS | board::arc::TRANSFORM_ARCS | board::round_corners::ROUND_CORNERS | board::teardrop::EDIT_TEARDROPS) {
            let before = self.revision;
            let result = match id {
                board::arc::SET_ARCS => self.set_arc_tracks(params)?,
                board::arc::TRANSFORM_ARCS => self.transform_arc_tracks(params)?,
                board::round_corners::ROUND_CORNERS => self.round_track_corners(params)?,
                _ => self.edit_teardrops(params)?,
            };
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(result);
        }
        if id == PLACE_FOOTPRINT_ARRAY {
            self.validate_project_command(id, params)?;
            return self.place_footprint_array_reply(params, Some(&mut inspect));
        }
        if is_assignment_preview(id, params) {
            self.validate_project_command(id, params)?;
            return if matches!(id, nets::SET_CLASSES | nets::SET_CLASSES_BULK) {
                self.preview_net_class_assignments(params)
            } else {
                self.preview_part_group_assignments(params)
            };
        }
        if matches!(id, net_classes::REMOVE | part_groups::REMOVE) && params["dry_run"].as_bool() == Some(true) {
            let removal = self.prepare_class_removal(id, params)?;
            return Ok(json!({"revision":self.revision(),"references":removal.references}));
        }
        if id == ADD_TRACKS
            && (params.get("remove_loops").and_then(Value::as_bool) == Some(true) || params.get("dry_run").and_then(Value::as_bool) == Some(true))
        {
            return self.add_tracks_with_report(params);
        }
        if id == RESHAPE_TRACKS && params.get("remove_loops").and_then(Value::as_bool) == Some(true) {
            return self.reshape_tracks_with_report(params);
        }
        if id == nets::intent::INSPECT {
            self.validate_project_command(id, params)?;
            return self.inspect_electrical_intent(params);
        }
        if id == nets::intent::SET {
            return self.apply(id, params).map(|revision| json!({"revision":revision}));
        }
        if is_document_preview(id, params) {
            return self.preview_edit(id, params);
        }
        if schematic::align::is_preview(id, params) {
            self.validate_project_command(id, params)?;
            return self.preview_symbol_arrangement(id, params);
        }
        if id == part_instances::SET_FIELDS {
            return self.set_part_fields(params);
        }
        if id == schematic::replace_text::REPLACE_TEXT {
            return self.replace_text(params);
        }
        if id == part_instances::INSPECT_FIELDS {
            self.validate_project_command(id, params)?;
            return self.inspect_part_fields();
        }
        if id == JOIN_WIRES {
            return self.join_wires(params);
        }
        if id == schematic::place_fields::PLACE_FIELDS {
            return self.place_fields(params);
        }
        if id == schematic::label_pins::LABEL_PINS {
            return self.label_pins(params);
        }
        if id == wire::route::ROUTE_WIRE {
            return self.route_wire(params);
        }
        if id == annotation::PREVIEW {
            self.validate_project_command(id, params)?;
            return self.preview_annotation(params);
        }
        if id == PREVIEW_REFERENCE_RENUMBER {
            self.validate_project_command(id, params)?;
            return self.reference_batch(params).map(|(report, _)| report);
        }
        if id == PREVIEW_REFERENCE_RENAME {
            self.validate_project_command(id, params)?;
            return self.preview_reference_rename(params);
        }
        if id == sheet_split::PREVIEW {
            self.validate_project_command(id, params)?;
            return self.preview_split(params);
        }
        if id == sheet_split::PREVIEW_MERGE {
            self.validate_project_command(id, params)?;
            return self.preview_merge(params);
        }
        if id == wire::cleanup::PREVIEW {
            self.validate_project_command(id, params)?;
            return self.preview_wire_cleanup(params);
        }
        if id == INSPECT_JUNCTION {
            return self.inspect_junction(params).map(|inspection| inspection.inspect());
        }
        if id == sheets::page::LIST_TEMPLATES {
            check_params(command(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?, params)?;
            return Ok(sheets::page::list_templates());
        }
        if matches!(id, clipboard_text::LABELS | clipboard_text::OUTLINE) {
            let text = self.prepare_text_clipboard(id, params)?;
            return Ok(json!({"clipboard":text,"revision":self.revision}));
        }
        if matches!(id, board::clipboard::COPY | board::clipboard::CUT) {
            let clipboard = if id == board::clipboard::CUT { self.cut_board(params)? } else { self.copy_board(params)? };
            let mut result = json!({"clipboard":clipboard.text,"revision":self.revision});
            if let Some(notice) = clipboard.notice {
                result["clipboard_notice"] = json!(notice);
            }
            return Ok(result);
        }
        if matches!(id, clipboard::COPY | clipboard::CUT) {
            let text = self.copy_schematic(params, id == clipboard::CUT)?;
            if id == clipboard::CUT {
                self.apply(id, params)?;
            }
            return Ok(json!({"clipboard":text,"revision":self.revision}));
        }
        if id == clipboard::blocks::CAPTURE {
            self.validate_project_command(id, params)?;
            return self.capture_block(params);
        }
        if id == clipboard::blocks::INSERT && params["dry_run"].as_bool() == Some(true) {
            self.validate_project_command(id, params)?;
            return self.block_candidate(params, true).map(|(_, preview)| preview);
        }
        if id.starts_with("library.") {
            let before = self.revision;
            let result = self.library_command(id, params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(result);
        }
        if id == library::sources::lifecycle::ADOPT {
            let before = self.revision();
            let result = self.adopt_lifecycle(params)?;
            if self.revision() != before {
                self.report_committed(id, params);
            }
            return Ok(result);
        }
        if id == library::sources::lifecycle::INSPECT {
            return self.inspect_lifecycle(params);
        }
        if review_comments::is_command(id) {
            let before = self.revision();
            let result = self.comment_command(id, params)?;
            if self.revision() != before {
                self.report_committed(id, params);
            }
            return Ok(result);
        }
        if matches!(id, kicad_import::IMPORT | altium_import::IMPORT) {
            let report = self.import_schematic(id, params)?;
            self.report_committed(id, params);
            return Ok(json!({"revision": self.revision, "report": report.to_json()}));
        }
        if id == easyeda_import::IMPORT {
            let report = self.import_easyeda(params)?;
            self.report_committed(id, params);
            return Ok(json!({"revision": self.revision, "report": report.to_json()}));
        }
        if id == COMPLETE_PACKAGES {
            return self.complete_packages(params);
        }
        if id == schematic::swap_units::SWAP_UNITS {
            return self.swap_units(params);
        }
        if id == PREVIEW_ASSEMBLY_PROFILE {
            self.validate_project_command(id, params)?;
            return self.preview_assembly_profile(params);
        }
        if id == EXPORT_FABRICATION {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"fabrication":self.fabrication_report(params)?}));
        }
        if id == INSPECT_PAD_OPENINGS {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"openings":self.pad_opening_report(params)?}));
        }
        if id == EXPORT_ASSEMBLY {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"assembly":self.assembly_report(params)?}));
        }
        if id == board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING {
            self.validate_project_command(id, params)?;
            return self.assembly_drawing_report(params);
        }
        if id == board::fabrication::drawing::EXPORT_FABRICATION_DRAWING {
            self.validate_project_command(id, params)?;
            return self.fabrication_drawing_report(params);
        }
        if id == INSPECT_VARIANTS {
            self.validate_project_command(id, params)?;
            return self.inspect_variants();
        }
        if matches!(id, SET_VARIANT_OVERRIDES | SET_VARIANT_SUBSTITUTION) && params["dry_run"].as_bool() == Some(true) {
            self.validate_project_command(id, params)?;
            return self.preview_variant(id, params);
        }
        if id == EXPORT_VARIANT_MATRIX {
            self.validate_project_command(id, params)?;
            return self.export_variant_matrix();
        }
        if id == BOM || id == EXPORT_BOM {
            self.validate_project_command(id, params)?;
            return self.bom_report(id, params);
        }
        if id == CHECK_BOM {
            self.validate_project_command(id, params)?;
            return self.bom_findings(params);
        }
        if id == COMPARE_BOM {
            self.validate_project_command(id, params)?;
            return self.bom_changes(params);
        }
        if id == INSPECT_LAYER_GROUPS {
            self.validate_project_command(id, params)?;
            let setup = self.open_project()?.board_setup().ok_or_else(|| CommandError::Unavailable("initialize board setup first".into()))?;
            return Ok(json!({"revision":self.revision,"layer_groups":setup.layer_groups()}));
        }
        if matches!(id, EXPORT_STACKUP_IPC2581 | PREVIEW_STACKUP_IPC2581) {
            return self.stackup_exchange(id, params);
        }
        if id == EXPORT_TEST_POINT_PLOT {
            self.validate_project_command(id, params)?;
            return self.test_point_plot(params);
        }
        if id == EXPORT_TEST_POINTS {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"test_points":self.test_point_report(params, true)?}));
        }
        if id == board::impedance::CALCULATE_IMPEDANCE {
            self.validate_project_command(id, params)?;
            return self.board_calculate_impedance(params);
        }
        if id == netlist::EXPORT_NETLIST {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"netlist":self.netlist_report(params)?}));
        }
        if id == netlist::COMPARE_NETLIST {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"comparison":self.compare_netlist(params)?}));
        }
        if id == netlist::EXPORT_BOARD_NETLIST {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"netlist":self.board_netlist_report(params)?}));
        }
        if id == nets::PROPOSE_PAIRS {
            self.validate_project_command(id, params)?;
            return self.propose_pairs(params);
        }
        if id == board::dxf::EXPORT_DXF {
            self.validate_project_command(id, params)?;
            return self.dxf_report(params);
        }
        if id == board::specctra::EXPORT_SPECCTRA_DSN {
            self.validate_project_command(id, params)?;
            return self.specctra_dsn_report(params);
        }
        if id == board::easyeda_export::EXPORT_EASYEDA_PRO {
            self.validate_project_command(id, params)?;
            return self.easyeda_pro_report(params);
        }
        if id == board::idf::EXPORT_IDF {
            self.validate_project_command(id, params)?;
            return self.idf_report(params);
        }
        if id == board::fabrication::ipc2581::EXPORT_IPC2581 {
            self.validate_project_command(id, params)?;
            return self.ipc2581_report(params);
        }
        if id == board::fabrication::review::connectivity::CHECK_CONNECTIVITY {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"connectivity":self.fabrication_connectivity_report(params)?}));
        }
        if id == CHECK_OUTPUT_ORIGINS {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"origin_check":self.check_output_origins_report(params)?}));
        }
        if id == nets::FIND_CLASS_CANDIDATES {
            self.validate_project_command(id, params)?;
            return self.find_net_class_candidates(params);
        }
        if id == nets::INSPECT_CLASSES {
            self.validate_project_command(id, params)?;
            return self.inspect_net_class_target(params);
        }
        if matches!(id, nets::CREATE_PAIR | nets::UPDATE_PAIR | nets::REMOVE_PAIR) && params["dry_run"].as_bool() == Some(true) {
            self.validate_project_command(id, params)?;
            return self.preview_pair_edit(id, params);
        }
        if id == net_labels::bus::INSPECT {
            self.validate_project_command(id, params)?;
            return self.inspect_bus_members(params);
        }
        if id == buses::INSPECT {
            self.validate_project_command(id, params)?;
            return self.inspect_buses(params);
        }
        if id == schematic::sheet_inspect::INSPECT_SHEET {
            self.validate_project_command(id, params)?;
            return self.sheet_query(params);
        }
        if id == page_references::LIST {
            self.validate_project_command(id, params)?;
            return self.page_references_query(params);
        }
        if id == schematic_pdf::EXPORT_PDF {
            self.validate_project_command(id, params)?;
            return self.schematic_pdf_report(params);
        }
        if id == easyeda_export::EXPORT_SCHEMATIC {
            self.validate_project_command(id, params)?;
            return self.easyeda_schematic_report();
        }
        if id == nets::SHEET_OVERVIEW {
            self.validate_project_command(id, params)?;
            return self.sheet_overview_query(params);
        }
        if id == nets::INSPECT_APPEARANCE {
            self.validate_project_command(id, params)?;
            return self.inspect_net_appearance(params);
        }
        if id == board::circular_guide::INSPECT_GUIDES {
            self.validate_project_command(id, params)?;
            return self.circular_guides(params);
        }
        if id == board::class_rules::ROUTE_RULES {
            self.validate_project_command(id, params)?;
            return self.route_rule_query(params);
        }
        if id == board::preroute::PREROUTE_CHECK {
            self.validate_project_command(id, params)?;
            return self.board_preroute_check(params);
        }
        if id == board::replication::MATCH_BLOCK_TARGETS {
            self.validate_project_command(id, params)?;
            return self.match_block_targets(params);
        }
        if id == board::region::INSPECT_REGION {
            self.validate_project_command(id, params)?;
            return self.region_query(params);
        }
        if id == board::matching_objects::FIND_MATCHING {
            self.validate_project_command(id, params)?;
            return self.matching_objects(params);
        }
        if id == board::connectivity_selection::RESOLVE {
            self.validate_project_command(id, params)?;
            return self.connectivity_selection(params);
        }
        if id == board::bus_selection::RESOLVE_BUS {
            self.validate_project_command(id, params)?;
            return self.resolve_bus_connections(params);
        }
        if id == board::via_nets::INSPECT_VIA_CONTACTS {
            self.validate_project_command(id, params)?;
            return self.inspect_via_contacts(params);
        }
        if id == board::power::TRACK_CAPACITY {
            self.validate_project_command(id, params)?;
            return self.track_capacity_query(params);
        }
        if id == board::power::CURRENT_NECKS {
            self.validate_project_command(id, params)?;
            return self.current_necks_query(params);
        }
        if id == board::power::VOLTAGE_DROP {
            self.validate_project_command(id, params)?;
            return self.voltage_drop_query(params);
        }
        if id == board::power::VOLTAGE_DROP_CONTEXT {
            self.validate_project_command(id, params)?;
            return self.voltage_drop_context(params);
        }
        if id == board::placement_report::PLACEMENT_REPORT {
            self.validate_project_command(id, params)?;
            return self.placement_report_query(params);
        }
        if id == board::statistics::STATISTICS {
            self.validate_project_command(id, params)?;
            return self.statistics_query(params);
        }
        if id == board::swap_proposal::PROPOSE_SWAPS {
            self.validate_project_command(id, params)?;
            return self.propose_swaps_query(params);
        }
        if id == board::placement_forces::PLACEMENT_FORCES {
            self.validate_project_command(id, params)?;
            return self.placement_forces_query(params);
        }
        if id == board::mass::BOARD_MASS {
            self.validate_project_command(id, params)?;
            return self.board_mass_query(params);
        }
        // Returns its own report; running it through apply too would read every model twice.
        if id == board::model_states::INSPECT_MODEL_STATES {
            return self.inspect_model_states(params);
        }
        if id == board::route_length::MEASURE_ROUTES {
            self.validate_project_command(id, params)?;
            return self.measure_routes_query(params);
        }
        if id == board::matching_groups::report::REPORT {
            self.validate_project_command(id, params)?;
            return self.matching_group_report(params);
        }
        if id == board::route_length::MEASURE_SIGNAL_PATH {
            self.validate_project_command(id, params)?;
            return self.measure_signal_path_query(params);
        }
        if id == board::impedance::ESTIMATE_IMPEDANCE {
            self.validate_project_command(id, params)?;
            return self.estimate_impedance_query(params);
        }
        if id == board::impedance::SOLVE_ROUTED_NET {
            self.validate_project_command(id, params)?;
            return self.solve_routed_net_query(params);
        }
        if id == board::route::PLAN_ROUTE {
            self.validate_project_command(id, params)?;
            return self.route_plan_query(params);
        }
        if id == CHECK_HEIGHTS {
            self.validate_project_command(id, params)?;
            return self.height_check(params);
        }
        if id == board::route_quality::ROUTE_QUALITY {
            self.validate_project_command(id, params)?;
            return self.route_quality_query(params);
        }
        if id == CHECK_ASSEMBLY {
            self.validate_project_command(id, params)?;
            return self.assembly_check(params);
        }
        if id == board::drc::capability::CHECK_CAPABILITY {
            self.validate_project_command(id, params)?;
            return self.capability_report(params);
        }
        if id == UNFILL_ZONES {
            return self.unfill_zones(params);
        }
        if id == REFILL_ZONES {
            self.validate_project_command(id, params)?;
            return self.refill_zones(params);
        }
        if id == board::fill::INSPECT_FILL {
            self.validate_project_command(id, params)?;
            return self.inspect_zone_fill(params);
        }
        if id == design_rules::KINDS {
            self.validate_project_command(id, params)?;
            self.open_project()?;
            let mut catalogue = design_rules::catalogue();
            catalogue["revision"] = json!(self.revision());
            return Ok(catalogue);
        }
        if id == design_rules::INSPECT {
            self.validate_project_command(id, params)?;
            return self.design_rule_query(params);
        }
        if id == rule_set::EXPORT {
            self.validate_project_command(id, params)?;
            return self.export_rule_set(params);
        }
        if id == rule_set::EXPORT_TEMPLATE {
            self.validate_project_command(id, params)?;
            return self.export_rule_template(params);
        }
        if id == rule_set::PREVIEW {
            self.validate_project_command(id, params)?;
            return self.preview_rule_set(params);
        }
        if id == rule_set::DIFF {
            self.validate_project_command(id, params)?;
            return self.diff_rule_sets(params);
        }
        if id == rule_set::EXPORT_CSV {
            self.validate_project_command(id, params)?;
            return self.export_rule_csv(params);
        }
        if id == rule_set::PREVIEW_CSV {
            self.validate_project_command(id, params)?;
            return self.preview_rule_csv(params);
        }
        if id == board::census::CENSUS {
            self.validate_project_command(id, params)?;
            return Ok(json!({"revision":self.revision,"census":self.board_census(params)?}));
        }
        if matches!(id, net_classes::INSPECT | net_classes::RESOLVE) {
            self.validate_project_command(id, params)?;
            return self.net_class_query(id, params);
        }
        if matches!(id, part_groups::INSPECT | part_groups::INSPECT_GROUPS) {
            self.validate_project_command(id, params)?;
            return self.part_group_query(id, params);
        }
        if id == part_groups::FIND_GROUP_CANDIDATES {
            self.validate_project_command(id, params)?;
            return self.find_part_group_candidates(params);
        }
        if id == board::matching_groups::INSPECT {
            self.validate_project_command(id, params)?;
            return self.inspect_matching_groups(params);
        }
        if matches!(id, board::matching_groups::CREATE | board::matching_groups::UPDATE | board::matching_groups::REMOVE) {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.edit_matching_group(id, params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if matches!(id, parameters::LIST | parameters::RESOLVE) {
            self.validate_project_command(id, params)?;
            return self.parameter_query(id, params);
        }
        if id == decoupling::INSPECT {
            self.validate_project_command(id, params)?;
            return self.decoupling_query(params);
        }
        if id == decoupling::EDIT {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.edit_decoupling(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == erc::voltage_rating::INSPECT {
            self.validate_project_command(id, params)?;
            return self.rating_rules_query(params);
        }
        if id == erc::voltage_rating::SET {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.set_rating_rules(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == pin_functions::SET {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.set_pin_function(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(json!({"revision":self.revision,"pin_function_change":report}));
        }
        if id == SET_OUTLINE_DIMENSION {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.set_outline_dimension(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == CHOOSE_TEST_POINTS {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.choose_test_points(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == EDIT_OUTLINE_CORNERS {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.edit_outline_corners(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == board::artwork_import::IMPORT_ARTWORK {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.import_artwork(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == MERGE_TRACKS {
            return self.merge_tracks(params);
        }
        if id == GLOSS_TRACKS {
            return self.gloss_tracks(params);
        }
        if id == RETRACE_TRACKS {
            return self.retrace_tracks(params);
        }
        if id == REPLACE_TRACK_PATH {
            return self.replace_track_path(params);
        }
        if id == SET_PROPERTY {
            return self.set_property(params);
        }
        if matches!(id, board::radius_route::ROUTE_RADIUS | board::circular_guide::ROUTE_GUIDE) {
            return self.route_radius(
                if id == board::circular_guide::ROUTE_GUIDE { board::circular_guide::ROUTE_GUIDE } else { board::radius_route::ROUTE_RADIUS },
                params,
            );
        }
        if id == STRAIGHTEN_TRACKS {
            return self.straighten_tracks(params);
        }
        if id == WIDEN_NECKS {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let report = self.widen_necks(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(report);
        }
        if id == TUNE_TRACK_LENGTH {
            self.validate_project_command(id, params)?;
            return self.tune_track_length(params);
        }
        if id == TUNE_PAIR_LENGTH {
            self.validate_project_command(id, params)?;
            return self.tune_pair_length(params);
        }
        if id == PROPOSE_PARALLEL_RUN_FIX {
            self.validate_project_command(id, params)?;
            return self.propose_parallel_run_fix(params);
        }
        if id == ROUTE_PAIR {
            self.validate_project_command(id, params)?;
            return self.route_pair(params);
        }
        if id == ROUTE_BUNDLE {
            self.validate_project_command(id, params)?;
            return self.route_bundle(params);
        }
        if id == UNROUTE_CONNECTION {
            return self.unroute_connection(params);
        }
        if id == UNROUTE_PART {
            return self.unroute_part(params);
        }
        if id == FENCE_ROUTE {
            return self.fence_route(params);
        }
        if id == STITCH_ZONES {
            return self.stitch_zones(params);
        }
        if matches!(id, ESCAPE_PADS | FANOUT_PADS) {
            return self.plan_pads(id, params);
        }
        if id == PREVIEW_BOARD_SETUP {
            return self.preview_board_setup_with_commit(params, || Ok(()));
        }
        if schematic::net_changes::reports_net_changes(id) {
            let net_changes = self.move_reporting_net_changes(id, params)?;
            let mut result =
                if schematic::net_changes::is_dry_run(id, params) { json!({"revision":self.revision,"dry_run":true}) } else { inspect(self) };
            if let Some(fields) = result.as_object_mut() {
                fields.insert("net_changes".into(), net_changes);
            }
            return Ok(result);
        }
        if reports_dragged_tracks(id, params) {
            return self.move_footprints_with_inspection(id, params, |_| Ok::<(), CommandError>(()), inspect);
        }
        if places_footprints(id) {
            let before = self.newest_footprint();
            self.apply(id, params)?;
            let mut result = inspect(self);
            result["courtyard_overlaps"] = self.placement_overlaps(before);
            return Ok(result);
        }
        if id == part_instances::PLACE_PART {
            let before = self.newest_part();
            self.apply(id, params)?;
            let mut result = self.inspect();
            if let Some(placed) = self.placed_part(before) {
                result["placed_part"] = placed;
            }
            return Ok(result);
        }
        if id == DRAW_WIRE {
            return self.draw_wire_with_changes(params, true);
        }
        if returns_created_ids(id) {
            let created = self.create_with_ids(id, params)?;
            let mut result = inspect(self);
            if let Some(fields) = result.as_object_mut() {
                fields.extend(created);
            }
            return Ok(result);
        }
        // The headless reference check returns its own report; running it through apply as
        // well would repeat the coverage geometry and discard the first report.
        if id == board::reference_check::CHECK {
            return self.check_reference_copper(params);
        }
        if id == board::plane_zone::PREVIEW_PLANE_ZONE {
            self.validate_project_command(id, params)?;
            return self.preview_plane_zone(params);
        }
        if id == board::plane_zone::APPLY_PLANE_ZONE {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let reply = self.apply_plane_zone(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(reply);
        }
        if id == SET_OUTLINE_FROM_DRAWINGS {
            self.validate_project_command(id, params)?;
            let before = self.revision;
            let result = self.set_outline_from_drawings(params)?;
            if self.revision != before {
                self.report_committed(id, params);
            }
            return Ok(result);
        }
        if id == APPLY_UPDATE {
            let outcome = self.board_update_apply_outcome(params);
            self.apply(id, params)?;
            let mut result = inspect(self);
            result["board_update_result"] = outcome.unwrap_or(Value::Null);
            return Ok(result);
        }
        self.apply(id, params)?;
        if id == wire::cleanup::CLEAN_UP {
            let mut result = self.inspect();
            result["wire_cleanup"] = self.wire_cleanup_reply(params)?;
            return Ok(result);
        }
        if id == board::identity::CREATE_BOARD {
            let mut result = inspect(self);
            if let Some(next) = self.create_board_next() {
                result["next"] = next;
            }
            return Ok(result);
        }
        if id == no_connect::CHECK {
            return self.no_connect_report();
        }
        if matches!(id, erc::RUN | erc::REPORT) {
            return self.erc_reply();
        }
        if id == erc::power_tree::POWER_TREE {
            return self.power_tree_reply();
        }
        if id == schematic::overlaps::CHECK {
            return self.symbol_overlap_report();
        }
        if id == PREVIEW_UPDATE {
            return Ok(json!({"revision":self.revision,"board_update_preview":self.board_update_report()}));
        }
        if id == CHECK_DESIGN {
            return Ok(json!({"revision":self.revision,"design_check":self.check_design(params)?}));
        }
        Ok(inspect(self))
    }

    /// Run a command as [`Self::execute`] would, but answer without the project inspection, for
    /// clients that asked for none. Creating a differential pair returns the stored record in
    /// `pair`. Footprint moves (see [`reports_dragged_tracks`]) return `dragged_tracks` and
    /// `courtyard_overlaps`, `pcb.place_near_pad` also returns `placement`,
    /// `pcb.copy_block_layout` also returns `block_layout`, and a footprint-move dry run adds `"dry_run": true`. Footprint placements return `courtyard_overlaps`. `schematic.draw_wire` adds `wire_changes`. Schematic moves
    /// and transforms (see [`schematic::net_changes::reports_net_changes`]) add `net_changes`, and
    /// their dry runs add `"dry_run": true` without publishing. Creating board
    /// commands include the identities they created (see [`Self::create_with_ids`]). Wire cleanup
    /// also returns `wire_cleanup.obstructed` and `wire_cleanup.skipped_locked_wires`. `schematic.place_part`
    /// adds `placed_part` (see [`Self::placed_part`]). `pcb.add_tracks` with `remove_loops` or
    /// `dry_run` set to `true` returns the revision plus `loop_removal`: an applied edit also
    /// returns the published `track_ids`, `via_ids` and `replacement_track_ids`, while a preview
    /// publishes nothing and returns no created IDs. A dry run of `project.set_variant_overrides` or
    /// `project.set_variant_substitution` returns its preview as `execute` does, which carries no
    /// project inspection. `pcb.apply_update` adds `board_update_result` as `execute` does.
    /// `pcb.set_property` returns `{revision, set_property, property_edit}` for both preview and apply.
    /// `pcb.place_footprint_array` returns `placement` and `courtyard_overlaps` alongside the
    /// revision; its dry run returns the preview without publishing any changes.
    /// Every other command returns the revision from [`Self::apply`].
    /// Scope and stale-revision refusals come first, as in `execute`.
    /// A reply to an edit that left a named net connected but unnamed carries `net_names_lost`.
    /// The schematic commands that create an object add its ID fields as `execute` does.
    /// As in `execute`, `schematic.place_symbol`, `schematic.place_part`, `schematic.place_unit` and `schematic.place_resistor`
    /// add `off_sheet`, with the paper's corners, when the symbol's center is outside the paper of the
    /// sheet they addressed; the placement is kept.
    pub fn execute_without_inspection(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        self.net_names_lost.clear();
        self.created = None;
        let mut reply = self.route_without_inspection(id, params)?;
        self.attach_net_names_lost(&mut reply);
        self.attach_created(&mut reply);
        self.attach_off_sheet(id, params, &mut reply);
        Ok(reply)
    }

    /// Route a command for [`Self::execute_without_inspection`], which adds `net_names_lost`.
    fn route_without_inspection(&mut self, id: &str, params: &Value) -> Result<Value, CommandError> {
        if id == SET_PROPERTY {
            return self.set_property(params);
        }
        if matches!(id, SET_VARIANT_OVERRIDES | SET_VARIANT_SUBSTITUTION) && params["dry_run"].as_bool() == Some(true) {
            return self.execute(id, params);
        }
        if id == PLACE_FOOTPRINT_ARRAY {
            self.authorize_command(id)?;
            self.refuse_stale(id, params)?;
            self.validate_project_command(id, params)?;
            return self.place_footprint_array_reply(params, None);
        }
        if id == ADD_TRACKS
            && (params.get("remove_loops").and_then(Value::as_bool) == Some(true) || params.get("dry_run").and_then(Value::as_bool) == Some(true))
        {
            return self.add_tracks_with_report(params);
        }
        if id == RESHAPE_TRACKS && params.get("remove_loops").and_then(Value::as_bool) == Some(true) {
            return self.reshape_tracks_with_report(params);
        }
        if id == DRAW_WIRE {
            return self.draw_wire_with_changes(params, false);
        }
        if id == nets::CREATE_PAIR && params["dry_run"].as_bool() != Some(true) {
            let revision = self.apply(id, params)?;
            return Ok(json!({"revision":revision,"pair":self.created_pair_reply(params)?}));
        }
        if places_footprints(id) {
            let before = self.newest_footprint();
            let revision = self.apply(id, params)?;
            return Ok(json!({"revision":revision,"courtyard_overlaps":self.placement_overlaps(before)}));
        }
        if id == part_instances::PLACE_PART {
            let before = self.newest_part();
            let revision = self.apply(id, params)?;
            let mut result = json!({"revision":revision});
            if let Some(placed) = self.placed_part(before) {
                result["placed_part"] = placed;
            }
            return Ok(result);
        }
        if returns_created_ids(id) {
            let mut result = self.create_with_ids(id, params)?;
            result.insert("revision".into(), json!(self.revision));
            return Ok(Value::Object(result));
        }
        if id == wire::cleanup::CLEAN_UP {
            let revision = self.apply(id, params)?;
            return Ok(json!({"revision":revision,"wire_cleanup":self.wire_cleanup_reply(params)?}));
        }
        if schematic::net_changes::reports_net_changes(id) {
            let net_changes = self.move_reporting_net_changes(id, params)?;
            let mut reply = json!({"revision":self.revision});
            if schematic::net_changes::is_dry_run(id, params) {
                reply["dry_run"] = Value::Bool(true);
            }
            reply["net_changes"] = net_changes;
            return Ok(reply);
        }
        if id == APPLY_UPDATE {
            let outcome = self.board_update_apply_outcome(params);
            let revision = self.apply(id, params)?;
            return Ok(json!({"revision":revision,"board_update_result":outcome}));
        }
        if !reports_dragged_tracks(id, params) {
            return self.apply(id, params).map(|revision| json!({"revision":revision}));
        }
        self.authorize_command(id)?;
        self.refuse_stale(id, params)?;
        let feedback = self.move_footprints(id, params, |_, _| Ok::<(), CommandError>(()))?;
        let mut reply = json!({"revision":self.revision});
        feedback.add_to(&mut reply, board::transform::is_dry_run(params));
        Ok(reply)
    }

    /// Run a footprint move (see [`reports_dragged_tracks`]) as [`Self::execute`] answers it, the
    /// project inspection with `dragged_tracks` and `courtyard_overlaps`, but hand that complete
    /// reply to `check_reply` before the edit is published. A dry run answers without the
    /// inspection and publishes nothing. A refusal from `check_reply` returns its error and leaves
    /// the project, revision, Undo/Redo and the observer untouched. Scope, stale-revision and
    /// move refusals come first, as in `execute`. Any other command is an invalid-params error.
    pub fn execute_footprint_move_with_reply_check<E: From<CommandError>>(
        &mut self,
        id: &str,
        params: &Value,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
    ) -> Result<Value, E> {
        self.execute_footprint_move_with_reply_check_and_inspector(id, params, check_reply, Self::inspect)
    }

    /// Like [`Self::execute_footprint_move_with_reply_check`], building the prospective project
    /// inspection through `inspect` so callers can time post-edit inspection separately.
    pub fn execute_footprint_move_with_reply_check_and_inspector<E: From<CommandError>>(
        &mut self,
        id: &str,
        params: &Value,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
        inspect: impl FnMut(&Self) -> Value,
    ) -> Result<Value, E> {
        if !reports_dragged_tracks(id, params) {
            return Err(CommandError::InvalidParams(format!("`{id}` is not a footprint move that reports dragged tracks")).into());
        }
        self.authorize_command(id)?;
        self.refuse_stale(id, params)?;
        self.move_footprints_with_inspection(id, params, check_reply, inspect)
    }

    /// Build the reply of a footprint move against the prospective project and let `check_reply`
    /// accept it before publication: the inspection with the move feedback (including the
    /// command's own report), or for a dry run the revision, `dry_run: true` and the
    /// feedback alone. A no-op move checks the unchanged inspection.
    fn move_footprints_with_inspection<E: From<CommandError>>(
        &mut self,
        id: &str,
        params: &Value,
        check_reply: impl FnOnce(&Value) -> Result<(), E>,
        mut inspect: impl FnMut(&Self) -> Value,
    ) -> Result<Value, E> {
        let dry_run = board::transform::is_dry_run(params);
        let mut reply = None;
        self.move_footprints(id, params, |session: &Self, feedback: &board::transform::MoveFeedback| -> Result<(), E> {
            let mut answer = if dry_run { json!({"revision":session.revision}) } else { inspect(session) };
            feedback.add_to(&mut answer, dry_run);
            check_reply(&answer)?;
            reply = Some(answer);
            Ok(())
        })?;
        reply.ok_or_else(|| CommandError::Unavailable("the footprint move produced no reply".into()).into())
    }

    /// Validate and plan a footprint move, report the dragged tracks, the courtyard overlaps
    /// that involve a moved footprint and the command's own report, if it has one, show
    /// `check` the session as it would be after the move, then publish it and tell the edit
    /// observer. Callers check scope and revision first.
    /// A refusal from `check` restores the session exactly (see [`Self::publish_change_checked`]).
    /// A no-op move publishes nothing, is not reported to the observer and reports no tracks or
    /// overlaps. A dry run (`dry_run: true`) plans, prepares and reports the move as it would be
    /// published, then shows `check` the unchanged session and publishes nothing;
    /// `pcb.place_near_pad` declares no `dry_run`, so catalog validation refuses one. The reported
    /// overlaps come from the same prepared candidate that the edit publishes. Courtyard
    /// overlaps are warnings and never refuse the move; zones are not refilled.
    fn move_footprints<E: From<CommandError>>(
        &mut self,
        id: &str,
        params: &Value,
        check: impl FnOnce(&Self, &board::transform::MoveFeedback) -> Result<(), E>,
    ) -> Result<board::transform::MoveFeedback, E> {
        self.validate_project_command(id, params)?;
        let (planned, report) = match id {
            SET_FOOTPRINT_TRANSFORM => {
                let planned = self.transformed_footprint(params)?;
                let detached = if board::transform::leaves_tracks(params) { Some(self.detached_tracks(&planned)?) } else { None };
                (planned, detached.map(|detached| ("detached_tracks", detached)))
            }
            PLACE_NEAR_PAD => {
                let (planned, placement) = self.placed_near_pad(params)?;
                (planned, Some(("placement", placement)))
            }
            ARRANGE_ON_CIRCLE => {
                let (planned, placement) = self.arranged_on_circle(params)?;
                (planned, Some(("placement", placement)))
            }
            SWAP_FOOTPRINTS => (self.swapped_footprints(params)?, None),
            COPY_BLOCK_LAYOUT => {
                let (planned, layout) = self.copied_block_layout(params)?;
                (planned, Some(("block_layout", layout)))
            }
            _ => (self.aligned_footprints(params)?, None),
        };
        let Some(next) = planned.next else {
            let feedback = board::transform::MoveFeedback::unchanged(planned.dragged).with_report(report);
            check(self, &feedback)?;
            return Ok(feedback);
        };
        let prepared = self.prepare_change(next)?;
        let feedback = board::transform::MoveFeedback::new(&prepared.snapshot, &planned.moved, planned.dragged).with_report(report);
        if board::transform::is_dry_run(params) {
            check(self, &feedback)?;
            return Ok(feedback);
        }
        self.publish_checked(prepared, |session| check(session, &feedback))?;
        self.report_committed(id, params);
        Ok(feedback)
    }

    /// Run the shared command without building an inspection snapshot. Returns the current
    /// revision, which remains unchanged on a no-op. Failed commands leave the project intact.
    /// Assignment previews validate the same final candidate as `execute` without publishing it;
    /// class-removal previews use the same read-only validation as `execute`. Other preview
    /// commands may replace runtime-only cached authority without an authored edit.
    /// `pcb.preview_relation` requires [`Self::execute`] to return its token; `apply` refuses
    /// it without replacing the current preview.
    /// Property and package dry runs validate a candidate without notifying the edit observer.
    /// Setup handlers retain their revision checks and specific state diagnostics even when
    /// availability disables the command on an open project.
    /// New projects allocate independent use/occurrence UUIDs; ordinary sheet creation shares
    /// that use while allocating a fresh occurrence after legacy metadata has been adopted.
    /// Scope is checked first, then a stale `expected_revision` is reported before other
    /// validation, except for `pcb.plan_route`.
    /// A command that advances the revision is reported to the edit observer once it has
    /// been adopted; failures, no-ops and queries are not reported. Copper commands report
    /// from their prepared publication path, which also serves direct prepared commits;
    /// `pcb.tune_track_length` and `pcb.tune_pair_length` are reported once, as the
    /// `pcb.replace_track_path` they commit.
    /// Board cut checks the encoded clipboard limit even though only the revision is returned.
    /// A label, power symbol or selection edit that leaves a named net connected but unnamed
    /// records it for [`Self::take_net_names_lost`]; every call first clears the earlier record.
    pub fn apply(&mut self, id: &str, params: &Value) -> Result<u64, CommandError> {
        self.net_names_lost.clear();
        self.created = None;
        if id == SET_BOARD_SETUP {
            return self.apply_board_setup_with_commit(params, || Ok(()));
        }
        if id == PREVIEW_BOARD_SETUP {
            self.cache_board_setup_preview(params, || Ok::<_, CommandError>(()))?;
            return Ok(self.revision);
        }
        phase_timing::timed("authorize", || self.authorize_command(id))?;
        phase_timing::timed("refuse_stale", || self.refuse_stale(id, params))?;
        if board::relations::commands::handles(id) {
            if id == board::relations::commands::PREVIEW {
                return Err(CommandError::Unavailable("Use Session::execute to preview a relation edit and receive its token.".into()));
            }
            if id == board::relations::commands::APPLY && self.checked_relation_apply_has_clipboard(params) {
                return Err(CommandError::Unavailable("Use the result-bearing execute entry point to apply a checked Cut.".into()));
            }
            self.relation_command(id, params, usize::MAX)?;
            return Ok(self.revision);
        }
        if id == board::clipboard::CUT {
            self.cut_board(params)?;
            return Ok(self.revision);
        }
        if is_assignment_preview(id, params) {
            self.validate_project_command(id, params)?;
            let candidate = if matches!(id, nets::SET_CLASSES | nets::SET_CLASSES_BULK) {
                self.prepare_net_class_assignments(params, false)?.0
            } else {
                self.prepare_part_group_assignments(params, false)?.0
            };
            if let Some(candidate) = candidate {
                self.prepare_change(candidate)?;
            }
            return Ok(self.revision);
        }
        if matches!(id, net_classes::REMOVE | part_groups::REMOVE) && params["dry_run"].as_bool() == Some(true) {
            self.prepare_class_removal(id, params)?;
            return Ok(self.revision);
        }
        if is_document_preview(id, params) {
            self.preview_edit(id, params)?;
            return Ok(self.revision);
        }
        if id == COMPLETE_PACKAGES {
            self.complete_packages(params)?;
            return Ok(self.revision);
        }
        if id == schematic::swap_units::SWAP_UNITS {
            self.swap_units(params)?;
            return Ok(self.revision);
        }
        if id == part_instances::SET_FIELDS {
            self.set_part_fields(params)?;
            return Ok(self.revision);
        }
        if id == schematic::replace_text::REPLACE_TEXT {
            self.replace_text(params)?;
            return Ok(self.revision);
        }
        if id == JOIN_WIRES {
            self.join_wires(params)?;
            return Ok(self.revision);
        }
        if id == clipboard::blocks::INSERT && params["dry_run"].as_bool() == Some(true) {
            self.validate_project_command(id, params)?;
            self.block_candidate(params, false)?;
            return Ok(self.revision);
        }
        if id == schematic::place_fields::PLACE_FIELDS {
            self.place_fields(params)?;
            return Ok(self.revision);
        }
        if id == schematic::label_pins::LABEL_PINS {
            self.label_pins(params)?;
            return Ok(self.revision);
        }
        if id == wire::route::ROUTE_WIRE {
            self.route_wire(params)?;
            return Ok(self.revision);
        }
        let before = self.revision;
        let named = net_labels::name_loss::may_remove_names(id, params).then(|| self.project.clone()).flatten();
        let revision = phase_timing::timed("command", || self.apply_command(id, params))?;
        if revision != before
            && let (Some(old), Some(new)) = (&named, &self.project)
        {
            self.net_names_lost = net_labels::name_loss::lost_names(old, new);
        }
        // Copper edits, a length tuning included, report from their prepared publication path.
        if revision != before && !board::track::preparation::can_prepare_copper_edit(id, params) {
            phase_timing::timed("report", || self.report_committed(id, params));
        }
        Ok(revision)
    }

    /// Take the nets the latest [`Self::apply`] left connected but without any label or power
    /// symbol, leaving none behind. Empty after a failed, unchanged or unrelated command. The
    /// editor shows these as a status warning; `execute` replies carry them as `net_names_lost`.
    pub fn take_net_names_lost(&mut self) -> Vec<net_labels::name_loss::NetNameLoss> {
        std::mem::take(&mut self.net_names_lost)
    }

    /// Add the reply fields naming the object the command created, if it created one (see
    /// [`Created::attach`]), taking the record so a later reply cannot repeat it.
    fn attach_created(&mut self, reply: &mut Value) {
        if let Some(created) = self.created.take() {
            created.attach(reply);
        }
    }

    /// Add `net_names_lost` to an object reply when the command left named nets unnamed,
    /// taking the record so a later reply cannot repeat it. Other replies are unchanged.
    fn attach_net_names_lost(&mut self, reply: &mut Value) {
        let lost = self.take_net_names_lost();
        if !lost.is_empty()
            && let Some(fields) = reply.as_object_mut()
        {
            fields.insert("net_names_lost".into(), lost.iter().map(net_labels::name_loss::NetNameLoss::to_json).collect());
        }
    }

    /// Run a creating board command (see [`returns_created_ids`]) with the same scope, revision
    /// and parameter checks as [`Self::apply`], and return reply fields naming what it created:
    /// `track_ids` (in path order), `via_ids` (in vertex order) and `replacement_track_ids` (new
    /// legs of replaced tracks, in replacement then leg order) for a route, `via_id` for a
    /// standalone via, `zone_id` for a zone, `drawing_id` for a board drawing and `zones` with the
    /// `changed`, `created` and `removed` IDs of a reshaped zone. A published
    /// zone or drawing is reported to the edit observer; copper edits report from their commit.
    /// A refused edit changes nothing and returns its error.
    fn create_with_ids(&mut self, id: &str, params: &Value) -> Result<serde_json::Map<String, Value>, CommandError> {
        self.authorize_command(id)?;
        self.refuse_stale(id, params)?;
        self.validate_project_command(id, params)?;
        let (field, created) = match id {
            _ if board::zones::reshape::handles(id) => {
                let changes = self.reshape_zones(id, params)?;
                self.report_committed(id, params);
                return Ok([("zones".to_owned(), changes.report())].into_iter().collect());
            }
            board::zones::ADD_ZONE => ("zone_id", self.edit_zone(id, params)?),
            ADD_DRAWING => ("drawing_id", self.edit_board_drawing(id, params)?),
            _ => return Ok(self.edit_tracks(id, params)?.map(|created| created.report()).unwrap_or_default()),
        };
        let mut fields = serde_json::Map::new();
        if let Some(created) = created {
            self.report_committed(id, params);
            fields.insert(field.into(), json!(created));
        }
        Ok(fields)
    }

    /// The highest footprint placement ID in the open project, if any. New placements always take
    /// higher ones, so comparing before and after a placement finds the footprints it created.
    fn newest_footprint(&self) -> Option<u64> {
        self.project.as_ref()?.board.footprints().last().map(|footprint| footprint.id)
    }

    /// The courtyard overlaps of the footprints a placement command created, given
    /// [`Self::newest_footprint`] from before it ran, as footprint moves report them: warnings with
    /// the design check's findings, bounded to its first entries. Edits nothing.
    fn placement_overlaps(&self, before: Option<u64>) -> Value {
        let view = self.project.as_ref().and_then(|project| project.board_view(project.board_target()?));
        let overlaps = view.map(|view| {
            let placed = view.project().board.footprints().iter().filter(|footprint| before.is_none_or(|before| footprint.id > before));
            let placed = placed.map(|footprint| format!("footprint-{}", footprint.id)).collect();
            board::drc::CourtyardOverlaps { board: Some(view.target.board), ..view.courtyard_overlaps_involving(&placed) }
        });
        overlaps.unwrap_or_default().report()
    }

    /// The highest part instance ID in the open project, if any. A new part always takes a
    /// higher one, so comparing before and after a placement finds the part it created.
    fn newest_part(&self) -> Option<u64> {
        self.project.as_ref()?.components.keys().next_back().copied()
    }

    /// Describe the part `schematic.place_part` created, given [`Self::newest_part`] from before
    /// it ran: its `component` ID, shared `reference`, and each placed unit's `unit`, `symbol` ID,
    /// `display_reference` and position, in placement order. `None` when no newer part exists.
    fn placed_part(&self, before: Option<u64>) -> Option<Value> {
        let project = self.project.as_ref()?;
        let (&id, part) = project.components.iter().next_back()?;
        if before.is_some_and(|before| id <= before) {
            return None;
        }
        let mut units: Vec<_> = project.all_symbols().filter(|symbol| symbol.component == id).collect();
        units.sort_by_key(|symbol| symbol.ordinal);
        let units: Vec<_> = units
            .iter()
            .map(|symbol| {
                json!({"unit":symbol.unit,"symbol":symbol.id(),"display_reference":symbol.display_reference(part.reference()),
                    "x_nm":symbol.position.x_nm,"y_nm":symbol.position.y_nm})
            })
            .collect();
        Some(json!({"component":part.id(),"reference":part.reference(),"units":units}))
    }

    /// Adopt a validated schematic import as a single undoable change.
    fn import_schematic(&mut self, id: &str, params: &Value) -> Result<import_report::Report, CommandError> {
        self.validate_project_command(id, params)?;
        let name = if params.get("name").is_some() { name_param(params)? } else { UNTITLED.to_owned() };
        let text = params["text"].as_str().ok_or_else(|| CommandError::InvalidParams("`text` must be a string".into()))?;
        let (project, report) = match id {
            kicad_import::IMPORT => {
                let result = kicad_import::import(text, &name)?;
                (result.project, result.report)
            }
            altium_import::IMPORT => {
                let result = altium_import::import(text, &name)?;
                (result.project, result.report)
            }
            _ => return Err(CommandError::Unknown(id.to_owned())),
        };
        self.change(Project::clone(&project))?;
        self.project_replaced = true;
        self.erc = None;
        Ok(report)
    }

    /// Replace the open project with one imported from the EasyEDA board row database text in
    /// `params`, as one undoable change. A refused or unreadable file leaves the session unchanged.
    fn import_easyeda(&mut self, params: &Value) -> Result<easyeda_import::Report, CommandError> {
        self.validate_project_command(easyeda_import::IMPORT, params)?;
        let name = if params.get("name").is_some() { name_param(params)? } else { UNTITLED.to_owned() };
        let imported = match (params.get("text").and_then(Value::as_str), params.get("archive").and_then(Value::as_str)) {
            (Some(text), None) => easyeda_import::import_standalone(&name, text)?,
            (None, Some(archive)) => {
                let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, archive)
                    .map_err(|_| CommandError::InvalidParams("`archive` must be base64".into()))?;
                easyeda_import::import_archive(&name, &bytes)?
            }
            _ => return Err(CommandError::InvalidParams("give exactly one of `text` or `archive`".into())),
        };
        self.change_replacing(Project::clone(&imported.project))?;
        self.project_replaced = true;
        self.erc = None;
        Ok(imported.report)
    }

    /// Tell the edit observer that `command` with `params` produced the current project. Large
    /// payloads (KiCad, Altium, EasyEDA, artwork and `.pcblock` imports) are reported as their SHA-256
    /// and length: the resulting project already carries everything a journal needs, and the file
    /// itself stays out of recovery records.
    pub(crate) fn report_committed(&self, command: &str, params: &Value) {
        if let (Some(observer), Some(project)) = (&self.observer, &self.project) {
            let mut params = params.clone();
            if matches!(
                command,
                kicad_import::IMPORT
                    | altium_import::IMPORT
                    | easyeda_import::IMPORT
                    | board::artwork_import::IMPORT_ARTWORK
                    | clipboard::blocks::INSERT
            ) && let Some(text) = params.get("text").and_then(Value::as_str).map(str::to_owned)
            {
                params["text"] = json!({"sha256": format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(text.as_bytes())), "bytes": text.len()});
            }
            if command == easyeda_import::IMPORT
                && let Some(archive) = params.get("archive").and_then(Value::as_str).map(str::to_owned)
            {
                params["archive"] =
                    json!({"sha256": format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(archive.as_bytes())), "bytes": archive.len()});
            }
            observer.committed(edits::CommittedEdit { command: command.to_owned(), params, revision: self.revision, project: project.clone() });
        }
    }

    /// Tell the edit observer that the current project is a new base for later edits.
    fn report_opened(&self) {
        if let (Some(observer), Some(project)) = (&self.observer, &self.project) {
            observer.opened(project.clone());
        }
    }

    /// Route a command to its query, library, sheet or project handler. See [`Self::apply`].
    fn apply_command(&mut self, id: &str, params: &Value) -> Result<u64, CommandError> {
        if id == board::arc::SET_ARCS {
            self.set_arc_tracks(params)?;
            return Ok(self.revision());
        }
        if id == board::round_corners::ROUND_CORNERS {
            self.round_track_corners(params)?;
            return Ok(self.revision());
        }
        if id == board::arc::TRANSFORM_ARCS {
            self.transform_arc_tracks(params)?;
            return Ok(self.revision());
        }
        if id == board::teardrop::EDIT_TEARDROPS {
            self.edit_teardrops(params)?;
            return Ok(self.revision());
        }
        // A read-only query that needs no project: accepted like `execute`, changing nothing.
        if id == sheets::page::LIST_TEMPLATES {
            check_params(command(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?, params)?;
            return Ok(self.revision);
        }
        // A read-only comparison; with `inputs` naming only files it needs no open project.
        if id == netlist::COMPARE_NETLIST {
            self.validate_project_command(id, params)?;
            self.compare_netlist(params)?;
            return Ok(self.revision);
        }
        // A read-only comparison of two rule-set documents; needs no open project.
        if id == rule_set::DIFF {
            self.validate_project_command(id, params)?;
            self.diff_rule_sets(params)?;
            return Ok(self.revision);
        }
        if id.starts_with("library.") {
            self.library_command(id, params)?;
            return Ok(self.revision);
        }
        if id == library::sources::lifecycle::ADOPT {
            self.adopt_lifecycle(params)?;
            return Ok(self.revision);
        }
        if review_comments::is_command(id) {
            self.comment_command(id, params)?;
            return Ok(self.revision);
        }
        if id == library::sources::lifecycle::INSPECT {
            self.inspect_lifecycle(params)?;
            return Ok(self.revision);
        }
        if id == INSPECT_JUNCTION {
            self.inspect_junction(params)?;
            return Ok(self.revision);
        }
        if sheets::scoped_command(id) {
            return self.apply_to_sheet(id, params);
        }
        self.apply_inner(id, params)
    }

    /// Check catalog parameters, board identity and availability without generating query data
    /// or changing the session. Layer-group inspection, IPC-2581 stackup export, output-recipe edits
    /// and reference-rename previews read or store only metadata, stackup and identity, the assembly
    /// check does not interpret stored copper arcs or teardrops (it
    /// reads package definitions with their orientation statements, the board's silkscreen
    /// settings, and placements with their references and positions), block matching reads
    /// only accepted parts, pins, nets and baseline references, and the impedance query uses only
    /// stackup and material data, so they can run regardless of copper geometry.
    /// On a board with circular tracks only the commands named by
    /// [`board::arc::lacks_support`] are refused; every other command runs there, and its own checks
    /// must see the arcs. Copper commands other than the copper edits refuse active teardrops.
    /// Track merge, straightening and unroute refuse active
    /// teardrops at admission for both preview and apply. Fabrication checks its copper support in
    /// the writer because a configured run can leave copper out, and the test-point report checks
    /// copper only when it needs to resolve a marked via. The Specctra export reports arcs,
    /// teardrops and locked copper it cannot resolve among what it leaves out, so they never block it.
    /// State-specific setup diagnostics remain with handlers.
    fn validate_project_command(&self, id: &str, params: &Value) -> Result<(), CommandError> {
        let command = command(id).ok_or_else(|| CommandError::Unknown(id.to_owned()))?;
        check_params(command, params)?;
        let reviews_reference_intent = matches!(id, SET_BOARD_SETUP | PREVIEW_BOARD_SETUP)
            && (params.get("reference_intent").is_some() || params.get("review_reference_bindings").is_some())
            || id == CANCEL_BOARD_SETUP_PREVIEW;
        let check_copper_geometry = id.starts_with("pcb.")
            && !reviews_reference_intent
            && !matches!(
                id,
                INSPECT_LAYER_GROUPS
                    | EXPORT_STACKUP_IPC2581
                    | SET_OUTPUT_RECIPE
                    | CHECK_ASSEMBLY
                    | CHECK_HEIGHTS
                    | board::drc::capability::CHECK_CAPABILITY
                    | EXPORT_FABRICATION
                    | EXPORT_TEST_POINT_PLOT
                    | EXPORT_TEST_POINTS
                    | INSPECT_PAD_OPENINGS
                    | EXPORT_ASSEMBLY
                    | board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING
                    | board::dxf::EXPORT_DXF
                    | board::fabrication::drawing::EXPORT_FABRICATION_DRAWING
                    | board::specctra::EXPORT_SPECCTRA_DSN
                    | board::easyeda_export::EXPORT_EASYEDA_PRO
                    | board::idf::EXPORT_IDF
                    | board::fabrication::ipc2581::EXPORT_IPC2581
                    | PREVIEW_REFERENCE_RENAME
                    | PREVIEW_REFERENCE_RENUMBER
                    | APPLY_REFERENCE_RENAME
                    | board::reference_check::CHECK
                    // Reads model bytes only, never copper, so arcs and teardrops never block it.
                    | board::model_states::INSPECT_MODEL_STATES
                    | board::via_nets::INSPECT_VIA_CONTACTS
                    | board::circular_guide::INSPECT_GUIDES
                    | board::fabrication::review::connectivity::CHECK_CONNECTIVITY
                    | CHECK_OUTPUT_ORIGINS
                    | board::replication::MATCH_BLOCK_TARGETS
                    | board::impedance::CALCULATE_IMPEDANCE
                    // Reads the stackup and one track record only, never arc or teardrop copper.
                    | board::impedance::ESTIMATE_IMPEDANCE
                    // Reads board outlines, pad contours and net classes only, never arc or teardrop copper.
                    | board::preroute::PREROUTE_CHECK
                    // Adds board drawings only, and refuses outlines on teardrop boards itself.
                    | board::artwork_import::IMPORT_ARTWORK
                    // Edit only the waiver list, which never changes copper, so teardrops never block them.
                    | board::drc::waivers::WAIVE_FINDING
                    | board::drc::waivers::REMOVE_WAIVER
                    // Edits only the removal limit, which never changes copper, so teardrops never block it.
                    | SET_REMOVAL_LIMIT
            );
        if board::arc::lacks_support(id)
            && let Some(project) = self.project().filter(|p| !p.board.arcs.is_empty())
        {
            project.resolve_board(params.get("board").and_then(Value::as_str))?;
            return Err(if project.board.relations.is_some() {
                board::relations::reason("arc_board", board::arc::UNSUPPORTED, Value::Null)
            } else {
                CommandError::Unavailable(board::arc::UNSUPPORTED.into())
            });
        }
        if check_copper_geometry
            && !matches!(id, board::teardrop::EDIT_TEARDROPS | SET_RULES)
            // Unroute, zone stitching and fencing cannot regenerate teardrops, and merge and straighten can absorb a track
            // referenced by an intent without reporting its loss in preview. Refuse them before planning.
            // The plane-zone commands carry their own restriction: an exact-match confirmation
            // edits no copper and stays available, while creation refuses in its own branch.
            // The reports edit nothing and give a reason for each figure teardrops rule out.
            && !matches!(
                id,
                board::plane_zone::PREVIEW_PLANE_ZONE
                    | board::plane_zone::APPLY_PLANE_ZONE
                    | board::statistics::STATISTICS
                    | board::mass::BOARD_MASS
            )
            && (matches!(
                id,
                MERGE_TRACKS | GLOSS_TRACKS | RETRACE_TRACKS | STRAIGHTEN_TRACKS | UNROUTE_CONNECTION | UNROUTE_PART | STITCH_ZONES | FENCE_ROUTE
            ) || !board::track::preparation::is_copper_edit(id))
            && let Some(project) = self.project().filter(|p| !p.board.teardrops.is_empty())
        {
            project.resolve_board(params.get("board").and_then(Value::as_str))?;
            return Err(CommandError::Unavailable(board::teardrop::UNSUPPORTED.into()));
        }
        if id == ASSIGN_FOOTPRINT && params.get("board").is_some() {
            self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        }
        if matches!(
            id,
            INITIALIZE_UPDATE_BASELINE
                | PREVIEW_UPDATE
                | PREVIEW_REFERENCE_RENAME
                | PREVIEW_REFERENCE_RENUMBER
                | APPLY_REFERENCE_RENAME
                | APPLY_UPDATE
                | SET_REMOVAL_LIMIT
                | APPLY_FOOTPRINT_REVISION
                | APPLY_FOOTPRINT_REVISIONS
                | PLACE_ASSIGNED_FOOTPRINT
                | PLACE_ASSIGNED_FOOTPRINTS
                | PLACE_FOOTPRINT
                | board::padstack::SET_PAD_PROPERTIES
                | SET_FOOTPRINT_TRANSFORM
                | PLACE_NEAR_PAD
                | ARRANGE_ON_CIRCLE
                | PLACE_FOOTPRINT_ARRAY
                | SET_FOOTPRINT_REFERENCE_OFFSET
                | SET_FOOTPRINT_REFERENCE_TEXT
                | SET_FOOTPRINT_REFERENCE_SETTINGS
                | TIDY_FOOTPRINT_REFERENCES
                | DELETE_FOOTPRINTS
                | INITIALIZE_BOARD_SETUP
                | SET_BOARD_SETUP
                | PREVIEW_BOARD_SETUP
                | CANCEL_BOARD_SETUP_PREVIEW
                | INSPECT_LAYER_GROUPS
                | EXPORT_STACKUP_IPC2581
                | PREVIEW_STACKUP_IPC2581
                | board::impedance::CALCULATE_IMPEDANCE
                | SET_RULES
                | SET_PLACEMENT_ORIGIN
                | PREVIEW_ASSEMBLY_PROFILE
                | ADOPT_ASSEMBLY_PROFILE
                | SET_SILKSCREEN
                | board::zones::ADD_ZONE
                | board::zones::SET_ZONE
                | board::zones::DELETE_ZONES
                | board::zones::reshape::SPLIT_ZONE
                | board::zones::reshape::MERGE_ZONES
                | board::zones::reshape::SUBTRACT_FROM_ZONE
                | board::zones::reshape::COPY_ZONE
                | ADD_DRAWING
                | SET_DRAWING
                | DELETE_DRAWING
                | EDIT_OUTLINE_CORNERS
                | board::artwork_import::IMPORT_ARTWORK
                | SET_OUTLINE_DIMENSION
                | SET_OUTLINE_FROM_DRAWINGS
                | ALIGN_FOOTPRINTS
                | SWAP_FOOTPRINTS
                | COPY_BLOCK_LAYOUT
                | CHECK_DESIGN
                | CHECK_ASSEMBLY
                | CHECK_HEIGHTS
                | board::drc::capability::CHECK_CAPABILITY
                | REFILL_ZONES
                | UNFILL_ZONES
                | board::fill::INSPECT_FILL
                | board::census::CENSUS
                | board::plane_zone::PREVIEW_PLANE_ZONE
                | board::plane_zone::APPLY_PLANE_ZONE
                | board::replication::MATCH_BLOCK_TARGETS
                | board::class_rules::ROUTE_RULES
                | board::connectivity_selection::RESOLVE
                | board::preroute::PREROUTE_CHECK
                | board::via_nets::INSPECT_VIA_CONTACTS
                | board::circular_guide::INSPECT_GUIDES
                | board::region::INSPECT_REGION
                | board::matching_objects::FIND_MATCHING
                | board::bus_selection::RESOLVE_BUS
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
                | EXPORT_FABRICATION
                | EXPORT_TEST_POINT_PLOT
                | EXPORT_TEST_POINTS
                | INSPECT_PAD_OPENINGS
                | EXPORT_ASSEMBLY
                | board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING
                | board::dxf::EXPORT_DXF
                | board::fabrication::drawing::EXPORT_FABRICATION_DRAWING
                | netlist::EXPORT_BOARD_NETLIST
                | board::specctra::EXPORT_SPECCTRA_DSN
                | board::easyeda_export::EXPORT_EASYEDA_PRO
                | board::idf::EXPORT_IDF
                | board::fabrication::ipc2581::EXPORT_IPC2581
                | board::fabrication::review::connectivity::CHECK_CONNECTIVITY
                | CHECK_OUTPUT_ORIGINS
                | ADD_TRACKS
                | ADD_VIA
                | ADD_VIA_ARRAY
                | MOVE_TRACKS
                | RESHAPE_TRACKS
                | REPLACE_TRACK_PATH
                | STRAIGHTEN_TRACKS
                | WIDEN_NECKS
                | TUNE_TRACK_LENGTH
                | TUNE_PAIR_LENGTH
                | PROPOSE_PARALLEL_RUN_FIX
                | ROUTE_PAIR
                | ROUTE_BUNDLE
                | board::radius_route::ROUTE_RADIUS
                | board::circular_guide::ROUTE_GUIDE
                | MERGE_TRACKS
                | GLOSS_TRACKS
                | RETRACE_TRACKS
                | SET_TRACK_WIDTH
                | SET_PROPERTY
                | SET_VIA_NET
                | SET_VIA_SIZE
                | SET_VIA_SPAN
                | DELETE_TRACKS
                | UNROUTE_CONNECTION
                | UNROUTE_PART
                | ESCAPE_PADS
                | FANOUT_PADS
                | SET_COPPER_LOCKED
                | SET_TEST_POINT
                | CHOOSE_TEST_POINTS
                | SET_VIA_STITCH_GROUP
                | REMOVE_STITCH_GROUP
                | SET_VIA_PROTECTION
                | STITCH_ZONES
                | FENCE_ROUTE
                | board::drc::waivers::WAIVE_FINDING
                | board::drc::waivers::REMOVE_WAIVER
        ) {
            self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
        }
        if matches!(id, board::arc::SET_ARCS | board::arc::TRANSFORM_ARCS | board::round_corners::ROUND_CORNERS | board::teardrop::EDIT_TEARDROPS) {
            self.open_project()?.resolve_board(params.get("board").and_then(Value::as_str))?;
            return Ok(());
        }
        let handler_checks_state = self.project.is_some()
            && matches!(
                id,
                board::reference_check::CHECK
                    | INITIALIZE_BOARD_SETUP
                    | SET_BOARD_SETUP
                    | PREVIEW_BOARD_SETUP
                    | CANCEL_BOARD_SETUP_PREVIEW
                    | SET_SILKSCREEN
                    | sheets::CREATE_SHEET
                    | sheets::DELETE_SHEET
            );
        if !handler_checks_state && !self.available(id) {
            return Err(CommandError::Unavailable(match id {
                board::matching_groups::CREATE
                | board::matching_groups::UPDATE
                | board::matching_groups::REMOVE
                | board::matching_groups::INSPECT
                | board::matching_groups::report::REPORT
                | rule_set::EXPORT
                | rule_set::EXPORT_TEMPLATE
                | rule_set::PREVIEW
                | rule_set::IMPORT
                | rule_set::EXPORT_CSV
                | rule_set::PREVIEW_CSV
                | rule_set::IMPORT_CSV
                    if self.project.is_some() =>
                {
                    "no physical board exists; create a board first".to_owned()
                }
                sheets::CREATE_SHEET
                | sheets::RENAME_SHEET
                | sheets::page::SET_PAGE
                | sheets::page::SET_TEMPLATE
                | simulation_setup::SET_SETUP
                | parameters::SET
                | parameters::LIST
                | parameters::RESOLVE
                | sheets::DELETE_SHEET
                | "project.rename"
                | netlist::EXPORT_NETLIST
                | pin_functions::SET
                | decoupling::EDIT
                | decoupling::INSPECT
                | erc::voltage_rating::SET
                | erc::voltage_rating::INSPECT
                | erc::waivers::WAIVE
                | erc::waivers::REMOVE
                | no_connect::SET
                | no_connect::CHECK
                | erc::RUN
                | erc::REPORT
                | erc::power_tree::POWER_TREE
                | schematic::overlaps::CHECK
                | net_classes::CREATE
                | net_classes::UPDATE
                | net_classes::REMOVE
                | net_classes::INSPECT
                | directives::SET
                | design_rules::CREATE
                | design_rules::UPDATE
                | design_rules::REMOVE
                | design_rules::INSPECT
                | design_rules::KINDS
                | rule_set::EXPORT
                | rule_set::EXPORT_TEMPLATE
                | rule_set::PREVIEW
                | rule_set::IMPORT
                | rule_set::EXPORT_CSV
                | rule_set::PREVIEW_CSV
                | rule_set::IMPORT_CSV
                | net_classes::RESOLVE
                | nets::CREATE_PAIR
                | nets::UPDATE_PAIR
                | nets::REMOVE_PAIR
                | nets::PROPOSE_PAIRS
                | nets::SET_CLASSES
                | nets::SET_CLASSES_BULK
                | nets::INSPECT_CLASSES
                | nets::FIND_CLASS_CANDIDATES
                | nets::intent::SET
                | nets::intent::INSPECT
                | nets::SHEET_OVERVIEW
                | page_references::SET
                | page_references::LIST
                | schematic_pdf::EXPORT_PDF
                | easyeda_export::EXPORT_SCHEMATIC
                | net_labels::bus::INSPECT
                | buses::DRAW
                | buses::SET
                | buses::DELETE
                | buses::PLACE_ENTRY
                | buses::SET_ENTRY
                | buses::DELETE_ENTRY
                | buses::INSPECT
                | schematic::sheet_inspect::INSPECT_SHEET
                | nets::SET_APPEARANCE
                | nets::SET_PROPERTIES
                | nets::INSPECT_APPEARANCE
                | part_groups::CREATE
                | part_groups::UPDATE
                | part_groups::REMOVE
                | part_groups::INSPECT
                | part_groups::SET_GROUPS
                | part_groups::SET_GROUPS_BULK
                | part_groups::INSPECT_GROUPS
                | part_groups::FIND_GROUP_CANDIDATES
                | board::matching_groups::CREATE
                | board::matching_groups::UPDATE
                | board::matching_groups::REMOVE
                | board::matching_groups::INSPECT
                | board::matching_groups::report::REPORT
                | nets::PROMOTE
                | nets::RESOLVE_AMBIGUITY
                | PLACE_RESISTOR
                | PLACE_SYMBOL
                | PLACE_UNIT
                | COMPLETE_PACKAGES
                | schematic::swap_units::SWAP_UNITS
                | part_instances::PLACE_PART
                | part_instances::SET_PART
                | part_instances::SET_FIELDS
                | part_instances::INSPECT_FIELDS
                | CONNECT_PINS
                | MOVE_SYMBOL
                | ROTATE_SYMBOL
                | MIRROR_SYMBOL
                | DELETE_SYMBOL
                | SET_SYMBOL_FIELDS
                | annotation::PREVIEW
                | annotation::APPLY
                | clipboard::blocks::CAPTURE
                | clipboard::blocks::INSERT
                | sheet_split::PREVIEW
                | sheet_split::SPLIT
                | sheet_split::PREVIEW_MERGE
                | sheet_split::MERGE
                | wire::cleanup::PREVIEW
                | wire::cleanup::CLEAN_UP
                | wire::lock::SET_WIRES_LOCKED
                | PLACE_FOOTPRINT
                | ASSIGN_FOOTPRINT
                | INITIALIZE_UPDATE_BASELINE
                | PREVIEW_UPDATE
                | PREVIEW_REFERENCE_RENAME
                | PREVIEW_REFERENCE_RENUMBER
                | APPLY_REFERENCE_RENAME
                | APPLY_UPDATE
                | SET_REMOVAL_LIMIT
                | APPLY_FOOTPRINT_REVISION
                | APPLY_FOOTPRINT_REVISIONS
                | CANCEL_UPDATE
                | PLACE_ASSIGNED_FOOTPRINT
                | PLACE_ASSIGNED_FOOTPRINTS
                | board::padstack::SET_PAD_PROPERTIES
                | SET_FOOTPRINT_TRANSFORM
                | PLACE_NEAR_PAD
                | ARRANGE_ON_CIRCLE
                | PLACE_FOOTPRINT_ARRAY
                | SET_FOOTPRINT_REFERENCE_OFFSET
                | SET_FOOTPRINT_REFERENCE_TEXT
                | SET_FOOTPRINT_REFERENCE_SETTINGS
                | TIDY_FOOTPRINT_REFERENCES
                | DELETE_FOOTPRINTS
                | SET_RULES
                | SET_PLACEMENT_ORIGIN
                | PREVIEW_ASSEMBLY_PROFILE
                | ADOPT_ASSEMBLY_PROFILE
                | SET_SILKSCREEN
                | DRAW_WIRE
                | DELETE_WIRE
                | SLICE_WIRE
                | JOIN_WIRES
                | schematic::place_fields::PLACE_FIELDS
                | schematic::replace_text::REPLACE_TEXT
                | schematic::label_pins::LABEL_PINS
                | wire::route::ROUTE_WIRE
                | BREAK_WIRE
                | DELETE_WIRE_SEGMENT
                | INSPECT_JUNCTION
                | DETACH_JUNCTION_BRANCH
                | MOVE_WIRE_SEGMENT
                | MOVE_WIRE_CORNER
                | MOVE_JUNCTION
                | ATTACH_JUNCTION
                | HEAL_WIRES
                | MOVE_ITEMS
                | MIRROR_ITEMS
                | ROTATE_ITEMS
                | schematic::align::ALIGN_SYMBOLS
                | schematic::align::DISTRIBUTE_SYMBOLS
                | DELETE_ITEMS
                | INITIALIZE_BOARD_SETUP
                | SET_BOARD_SETUP
                | PREVIEW_BOARD_SETUP
                | CANCEL_BOARD_SETUP_PREVIEW => "no project is open".to_owned(),
                "edit.undo" => "nothing to undo".to_owned(),
                "edit.redo" => "nothing to redo".to_owned(),
                _ => format!("`{id}` can't run now"),
            }));
        }
        Ok(())
    }

    /// Dispatch validated commands inside one atomic sheet transaction or the project session.
    /// External symbol placement names missing revision/digest guards before catalog resolution.
    fn apply_inner(&mut self, id: &str, params: &Value) -> Result<u64, CommandError> {
        phase_timing::timed("validate", || self.validate_project_command(id, params))?;
        match id {
            kicad_import::IMPORT | altium_import::IMPORT => self.import_schematic(id, params).map(|_| ())?,
            easyeda_import::IMPORT => self.import_easyeda(params).map(|_| ())?,
            "project.new" => {
                self.change(Project {
                    name: if params.get("name").is_some() { name_param(params)? } else { UNTITLED.to_owned() },
                    id: fresh_id()?,
                    numeric_id_high_water: Some(0),
                    sheets: Arc::new(vec![sheets::SchematicSheet {
                        occurrence_id: Some(fresh_id()?),
                        page: Some(sheets::page::Page::new_sheet()),
                        ..sheets::SchematicSheet::empty(fresh_id()?, "Main".into())
                    }]),
                    sheet_index: 0,
                    components: Arc::default(),
                    pin_functions: Arc::default(),
                    decoupling: Arc::default(),
                    rating_rules: Arc::default(),
                    erc_waivers: Arc::default(),
                    units: Arc::default(),
                    page_reference_settings: None,
                    page_references: Arc::default(),
                    schematic_packages: Arc::default(),
                    board: Arc::new(Board::for_new_project(params["create_board"].as_bool().unwrap_or(false))?),
                    named_graph: Arc::default(),
                    asset_payloads: Arc::default(),
                    linked_steps: Arc::default(),
                    model_storage: Arc::default(),
                    rejected_model_assets: Arc::default(),
                    board_graphics: Arc::default(),
                    board_fill: Arc::default(),
                    via_contacts: Arc::default(),
                    upgraded_from: None,
                    layout: Some(persistence::layout::Layout::default()),
                    circuit_use: Some(fresh_id()?),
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
                    prefer_compact_part_groups: false,
                })?;
                self.annotation_preview = None;
                self.adoption_preview = None;
                self.erc = None;
            }
            "project.rename" => {
                let name = name_param(params)?;
                let previous = self.open_project()?;
                if previous.name != name {
                    let project = previous.with_checked_name(name, self.revision + 1)?;
                    self.publish_prepared_change(project, 0);
                }
            }
            board::identity::CREATE_BOARD => self.create_board(params)?,
            no_connect::SET => self.set_no_connect(params)?,
            decoupling::EDIT => {
                self.edit_decoupling(params)?;
            }
            decoupling::INSPECT => {
                self.decoupling_query(params)?;
            }
            erc::waivers::WAIVE => self.waive_erc_finding(params)?,
            erc::waivers::REMOVE => self.remove_erc_waiver(params)?,
            erc::voltage_rating::SET => {
                self.set_rating_rules(params)?;
            }
            erc::voltage_rating::INSPECT => {
                self.rating_rules_query(params)?;
            }
            pin_functions::SET => {
                self.set_pin_function(params)?;
            }
            no_connect::CHECK | erc::REPORT | erc::power_tree::POWER_TREE | schematic::overlaps::CHECK => {
                self.open_project()?;
            }
            erc::RUN => self.run_erc(params)?,
            net_classes::CREATE | net_classes::UPDATE | net_classes::REMOVE => self.edit_net_class(id, params)?,
            net_classes::INSPECT | net_classes::RESOLVE => {
                self.net_class_query(id, params)?;
            }
            nets::CREATE_PAIR | nets::UPDATE_PAIR | nets::REMOVE_PAIR => self.edit_pair(id, params)?,
            nets::PROPOSE_PAIRS => return Err(CommandError::Unavailable("Use execute to read the differential pair review list.".into())),
            nets::intent::SET => self.set_electrical_intent(params)?,
            nets::intent::INSPECT => {
                self.inspect_electrical_intent(params)?;
            }
            nets::SET_CLASSES | nets::SET_CLASSES_BULK => self.set_net_classes(params)?,
            nets::FIND_CLASS_CANDIDATES => {
                self.find_net_class_candidates(params)?;
            }
            nets::INSPECT_CLASSES => {
                self.inspect_net_class_target(params)?;
            }
            net_labels::bus::INSPECT => {
                self.inspect_bus_members(params)?;
            }
            page_references::SET => self.set_page_references(params)?,
            page_references::LIST => {
                self.page_references_query(params)?;
            }
            schematic_pdf::EXPORT_PDF => {
                self.schematic_pdf_report(params)?;
            }
            easyeda_export::EXPORT_SCHEMATIC => {
                self.easyeda_schematic_report()?;
            }
            nets::SHEET_OVERVIEW => {
                self.sheet_overview_query(params)?;
            }
            nets::SET_APPEARANCE => self.set_net_appearance(params)?,
            nets::SET_PROPERTIES => self.set_net_properties(params)?,
            nets::INSPECT_APPEARANCE => {
                self.inspect_net_appearance(params)?;
            }
            part_groups::CREATE | part_groups::UPDATE | part_groups::REMOVE => self.edit_part_group(id, params)?,
            part_groups::SET_GROUPS | part_groups::SET_GROUPS_BULK => self.set_part_instance_groups(params)?,
            part_groups::INSPECT | part_groups::INSPECT_GROUPS => {
                self.part_group_query(id, params)?;
            }
            board::matching_groups::CREATE | board::matching_groups::UPDATE | board::matching_groups::REMOVE => {
                self.edit_matching_group(id, params)?;
            }
            board::matching_groups::INSPECT => {
                self.inspect_matching_groups(params)?;
            }
            part_instances::INSPECT_FIELDS => {
                self.inspect_part_fields()?;
            }
            part_groups::FIND_GROUP_CANDIDATES => {
                self.find_part_group_candidates(params)?;
            }
            nets::PROMOTE => self.promote_net(params)?,
            nets::RESOLVE_AMBIGUITY => self.resolve_net_ambiguity(params)?,
            sheets::CREATE_SHEET | sheets::RENAME_SHEET | sheets::DELETE_SHEET => self.edit_sheet(id, params)?,
            sheets::page::SET_PAGE => self.set_page(params)?,
            sheets::page::SET_TEMPLATE => self.set_template(params)?,
            simulation_setup::SET_SETUP => self.set_simulation_setup(params)?,
            parameters::SET => self.set_parameter(params)?,
            parameters::LIST | parameters::RESOLVE => {
                self.parameter_query(id, params)?;
            }
            netlist::EXPORT_NETLIST => {
                self.export_netlist()?;
            }
            net_labels::ADD | net_labels::SET | net_labels::DELETE => self.edit_net_label(id, params)?,
            sheet_text::ADD | sheet_text::SET | sheet_text::DELETE => self.created = self.edit_text(id, params)?,
            sheet_graphics::ADD | sheet_graphics::SET | sheet_graphics::DELETE => self.edit_graphic(id, params)?,
            buses::DRAW | buses::SET | buses::DELETE | buses::PLACE_ENTRY | buses::SET_ENTRY | buses::DELETE_ENTRY => self.edit_bus(id, params)?,
            buses::INSPECT => {
                self.inspect_buses(params)?;
            }
            schematic::sheet_inspect::INSPECT_SHEET => {
                self.sheet_query(params)?;
            }
            hierarchy::CREATE_CHILD
            | hierarchy::PLACE_SHEET
            | hierarchy::RESIZE_SHEET
            | hierarchy::MOVE_SHEET
            | hierarchy::MOVE_SHEET_PIN
            | hierarchy::REMOVE_SHEET
            | hierarchy::ADD_LABEL
            | hierarchy::EDIT_LABEL
            | hierarchy::DELETE_LABEL => self.created = self.edit_hierarchy(id, params)?,
            PLACE_RESISTOR => {
                let resistor = self
                    .libraries
                    .latest_symbol("basic-components", "resistor")
                    .ok_or_else(|| CommandError::Unavailable("Basic components has no resistor symbol".to_owned()))?;
                self.place_symbol_from(resistor, params, true)?;
            }
            part_instances::PLACE_PART => self.place_library_part(params)?,
            part_instances::SET_PART => self.edit_library_part(params)?,
            PLACE_UNIT => {
                self.check_revision(params)?;
                let component = params["component"]
                    .as_str()
                    .and_then(|id| schematic::wiring::parse_id(id, "component-"))
                    .and_then(|id| self.project.as_ref()?.components.get(&id))
                    .ok_or_else(|| CommandError::NotFound("unknown part instance".into()))?;
                self.place_symbol(component.definition.clone(), params)?;
            }
            PLACE_SYMBOL => {
                let library = params["library"].as_str().unwrap_or("basic-components");
                let id = params["definition"].as_str().unwrap_or_default();
                let revision = params.get("definition_revision").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
                let legacy = ["library", "definition_revision", "definition_digest"].iter().all(|name| params.get(*name).is_none());
                if !legacy && revision.is_none() {
                    return Err(CommandError::InvalidParams("`definition_revision` is required for explicit library selections".into()));
                }
                if !legacy && params.get("definition_digest").is_none() {
                    return Err(CommandError::InvalidParams("`definition_digest` is required for explicit library selections".into()));
                }
                let definition = match revision {
                    Some(revision) => self.libraries.symbol(library, id, revision),
                    None => self.libraries.latest_symbol(library, id),
                }
                .ok_or_else(|| CommandError::NotFound("unknown symbol definition".into()))?;
                if !legacy
                    && params["definition_digest"].as_str()
                        != Some(library::sources::symbol_digest(&definition).map_err(CommandError::InvalidParams)?.as_str())
                {
                    return Err(CommandError::InvalidParams("symbol content changed; search the library again".into()));
                }
                self.created = Some(Created::Symbol(self.place_symbol_from(definition, params, true)?));
            }
            CONNECT_PINS => self.connect_pins(params)?,
            DRAW_WIRE => self.draw_wire(params)?,
            DELETE_WIRE => self.delete_wire(params)?,
            SLICE_WIRE => self.slice_wire(params)?,
            JOIN_WIRES => self.join_crossing(params)?,
            schematic::place_fields::PLACE_FIELDS => self.place_fields_edit(params)?,
            schematic::label_pins::LABEL_PINS => self.label_pins_edit(params)?,
            wire::route::ROUTE_WIRE => self.route_wire_edit(params)?,
            MOVE_WIRE_SEGMENT => self.move_wire_segment(params)?,
            MOVE_WIRE_CORNER => self.move_wire_corner(params)?,
            MOVE_JUNCTION => self.move_junction(params)?,
            ATTACH_JUNCTION => self.attach_junction(params)?,
            HEAL_WIRES => self.heal_wires(params)?,
            BREAK_WIRE => self.break_wire(params)?,
            DELETE_WIRE_SEGMENT => self.delete_wire_segment(params)?,
            DETACH_JUNCTION_BRANCH => self.detach_junction_branch(params)?,
            MOVE_SYMBOL => self.move_symbol(params)?,
            clipboard_text::LABELS | clipboard_text::OUTLINE => {
                self.prepare_text_clipboard(id, params)?;
            }
            board::clipboard::COPY => {
                self.copy_board(params)?;
            }
            // A contact-preserving copper-only move publishes through the same prepared copper
            // job as the canvas release, so its observer report comes from that commit.
            board::movement::MOVE_ITEMS if board::track::preparation::can_prepare_copper_edit(id, params) => {
                self.edit_tracks(id, params)?;
            }
            board::movement::MOVE_ITEMS => self.move_board_items(params)?,
            board::clipboard::DELETE => self.delete_board_items(params)?,
            board::clipboard::PASTE => self.paste_board(params)?,
            clipboard::COPY => {
                self.copy_schematic(params, false)?;
            }
            clipboard::CUT => self.cut_schematic(params)?,
            clipboard::PASTE => self.paste_schematic(params)?,
            clipboard::blocks::CAPTURE => {
                self.capture_block(params)?;
            }
            clipboard::blocks::INSERT => {
                let (prepared, _) = self.block_candidate(params, false)?;
                if params["dry_run"].as_bool() != Some(true) {
                    self.publish(prepared);
                }
            }
            MOVE_ITEMS => self.move_items(params)?,
            MIRROR_ITEMS => self.mirror_items(params)?,
            ROTATE_ITEMS => self.rotate_items(params)?,
            schematic::align::ALIGN_SYMBOLS | schematic::align::DISTRIBUTE_SYMBOLS => self.arrange_symbols(id, params)?,
            DELETE_ITEMS => self.delete_items(params)?,
            ROTATE_SYMBOL => self.rotate_symbol(params)?,
            MIRROR_SYMBOL => self.mirror_symbol(params)?,
            DELETE_SYMBOL => self.delete_symbol(params)?,
            SET_SYMBOL_FIELDS => self.set_symbol_fields(params)?,
            annotation::PREVIEW => {
                self.preview_annotation(params)?;
            }
            annotation::APPLY => self.apply_annotation(params)?,
            sheet_split::PREVIEW => {
                self.preview_split(params)?;
            }
            sheet_split::SPLIT => self.split_sheet(params)?,
            sheet_split::PREVIEW_MERGE => {
                self.preview_merge(params)?;
            }
            sheet_split::MERGE => self.merge_sheet(params)?,
            wire::cleanup::PREVIEW => {
                self.preview_wire_cleanup(params)?;
            }
            wire::cleanup::CLEAN_UP => self.clean_up_wires(params)?,
            wire::lock::SET_WIRES_LOCKED => self.set_wires_locked(params)?,
            ASSIGN_FOOTPRINT => self.assign_footprint(params)?,
            INITIALIZE_UPDATE_BASELINE => self.initialize_update_baseline(params)?,
            PREVIEW_UPDATE => self.preview_board_update(params)?,
            PREVIEW_REFERENCE_RENUMBER => {
                self.reference_batch(params)?;
            }
            APPLY_REFERENCE_RENAME => self.apply_reference_batch(params)?,
            PREVIEW_REFERENCE_RENAME => {
                self.preview_reference_rename(params)?;
            }
            APPLY_UPDATE => self.apply_board_update(params)?,
            SET_REMOVAL_LIMIT => self.set_removal_limit(params)?,
            APPLY_FOOTPRINT_REVISION => self.apply_footprint_revision(params)?,
            APPLY_FOOTPRINT_REVISIONS => self.apply_footprint_revisions(APPLY_FOOTPRINT_REVISIONS, params)?,
            CANCEL_UPDATE => self.cancel_board_update(params)?,
            PLACE_ASSIGNED_FOOTPRINT => self.place_assigned_footprint(params)?,
            PLACE_ASSIGNED_FOOTPRINTS => self.place_assigned_footprints(params)?,
            PLACE_FOOTPRINT => self.place_footprint(params)?,
            board::padstack::SET_PAD_PROPERTIES => self.set_pad_properties(params)?,
            SET_FOOTPRINT_TRANSFORM => {
                self.set_footprint_transform(params)?;
            }
            PLACE_NEAR_PAD => {
                // Published here so that `apply` alone reports the edit to the observer.
                if let Some(next) = self.placed_near_pad(params)?.0.next {
                    self.change(next)?;
                }
            }
            ARRANGE_ON_CIRCLE => {
                let planned = self.arranged_on_circle(params)?.0;
                self.commit_planned_move(planned.next, planned.poses, params)?;
            }
            PLACE_FOOTPRINT_ARRAY => self.place_footprint_array(params)?,
            SET_FOOTPRINT_REFERENCE_OFFSET => self.set_footprint_reference_offset(params)?,
            SET_FOOTPRINT_REFERENCE_TEXT => self.set_footprint_reference_text(params)?,
            SET_FOOTPRINT_REFERENCE_SETTINGS => self.set_footprint_reference_settings(params)?,
            TIDY_FOOTPRINT_REFERENCES => self.tidy_footprint_references(params)?,
            DELETE_FOOTPRINTS => self.delete_footprints(params)?,
            INITIALIZE_BOARD_SETUP => self.initialize_board_setup(params)?,
            INSPECT_LAYER_GROUPS => {
                self.execute(id, params)?;
            }
            EXPORT_STACKUP_IPC2581 | PREVIEW_STACKUP_IPC2581 => {
                self.stackup_exchange(id, params)?;
            }
            board::impedance::CALCULATE_IMPEDANCE => {
                self.board_calculate_impedance(params)?;
            }
            CANCEL_BOARD_SETUP_PREVIEW => self.cancel_board_setup_preview(params)?,
            SET_RULES => self.set_rules(params)?,
            directives::SET => self.edit_directives(params)?,
            design_rules::CREATE | design_rules::UPDATE | design_rules::REMOVE => self.edit_design_rule(id, params)?,
            design_rules::KINDS => {
                self.open_project()?;
            }
            design_rules::INSPECT => {
                self.design_rule_query(params)?;
            }
            rule_set::EXPORT => {
                self.export_rule_set(params)?;
            }
            rule_set::EXPORT_TEMPLATE => {
                self.export_rule_template(params)?;
            }
            rule_set::PREVIEW => {
                self.preview_rule_set(params)?;
            }
            rule_set::IMPORT => self.import_rule_set(params)?,
            rule_set::EXPORT_CSV => {
                self.export_rule_csv(params)?;
            }
            rule_set::PREVIEW_CSV => {
                self.preview_rule_csv(params)?;
            }
            rule_set::IMPORT_CSV => self.import_rule_csv(params)?,
            SET_PLACEMENT_ORIGIN => self.set_placement_origin(params)?,
            SET_ASSEMBLY_PROFILE => self.set_assembly_profile(params)?,
            SET_OUTPUT_RECIPE => self.set_output_recipe(params)?,
            CREATE_VARIANT | RENAME_VARIANT | SET_VARIANT_POPULATION | SET_VARIANT_OVERRIDES | SET_VARIANT_SUBSTITUTION | DELETE_VARIANT => {
                self.edit_variant(id, params)?
            }
            part_instances::model_storage::SET_MODEL_STORAGE => self.set_model_storage(params)?,
            INSPECT_VARIANTS => {
                self.inspect_variants()?;
            }
            EXPORT_VARIANT_MATRIX => {
                self.export_variant_matrix()?;
            }
            BOM | EXPORT_BOM => {
                self.bom_report(id, params)?;
            }
            CHECK_BOM => {
                self.bom_findings(params)?;
            }
            COMPARE_BOM => {
                self.bom_changes(params)?;
            }
            ADOPT_ASSEMBLY_PROFILE => self.adopt_assembly_profile(params)?,
            PREVIEW_ASSEMBLY_PROFILE => return Err(CommandError::Unavailable("Use execute for an assembly profile preview.".into())),
            SET_SILKSCREEN => self.set_silkscreen(params)?,
            board::zones::ADD_ZONE | board::zones::SET_ZONE | board::zones::DELETE_ZONES => {
                self.edit_zone(id, params)?;
            }
            _ if board::zones::reshape::handles(id) => {
                self.reshape_zones(id, params)?;
            }
            ADD_DRAWING | SET_DRAWING | DELETE_DRAWING => {
                self.edit_board_drawing(id, params)?;
            }
            SET_OUTLINE_FROM_DRAWINGS => {
                self.set_outline_from_drawings(params)?;
            }
            EDIT_OUTLINE_CORNERS => {
                self.edit_outline_corners(params)?;
            }
            board::artwork_import::IMPORT_ARTWORK => {
                self.import_artwork(params)?;
            }
            SET_OUTLINE_DIMENSION => {
                self.set_outline_dimension(params)?;
            }
            ALIGN_FOOTPRINTS if board::track::preparation::can_prepare_copper_edit(id, params) => {
                self.edit_tracks(id, params)?;
            }
            ALIGN_FOOTPRINTS => {
                self.align_footprints(params)?;
            }
            SWAP_FOOTPRINTS => {
                self.swap_footprints(params)?;
            }
            COPY_BLOCK_LAYOUT => self.copy_block_layout(params)?,
            CHECK_DESIGN => self.validate_design_check(params)?,
            board::reference_check::CHECK => {
                self.check_reference_copper(params)?;
            }
            board::plane_zone::PREVIEW_PLANE_ZONE => {
                self.preview_plane_zone(params)?;
            }
            board::plane_zone::APPLY_PLANE_ZONE => {
                self.apply_plane_zone(params)?;
            }
            UNFILL_ZONES => {
                self.unfill_zones(params)?;
            }
            REFILL_ZONES => {
                self.refill_zones(params)?;
            }
            board::fill::INSPECT_FILL => {
                self.inspect_zone_fill(params)?;
            }
            board::circular_guide::INSPECT_GUIDES => {
                self.circular_guides(params)?;
            }
            board::census::CENSUS => {
                self.board_census(params)?;
            }
            board::class_rules::ROUTE_RULES => {
                self.route_rule_query(params)?;
            }
            board::preroute::PREROUTE_CHECK => {
                self.board_preroute_check(params)?;
            }
            board::replication::MATCH_BLOCK_TARGETS => {
                self.match_block_targets(params)?;
            }
            board::power::TRACK_CAPACITY => {
                self.track_capacity_query(params)?;
            }
            board::power::CURRENT_NECKS => {
                self.current_necks_query(params)?;
            }
            board::region::INSPECT_REGION => {
                self.region_query(params)?;
            }
            board::matching_objects::FIND_MATCHING => {
                self.matching_objects(params)?;
            }
            board::connectivity_selection::RESOLVE => {
                self.connectivity_selection(params)?;
            }
            board::bus_selection::RESOLVE_BUS => {
                self.resolve_bus_connections(params)?;
            }
            board::via_nets::INSPECT_VIA_CONTACTS => {
                self.inspect_via_contacts(params)?;
            }
            board::power::VOLTAGE_DROP => {
                self.voltage_drop_query(params)?;
            }
            board::power::VOLTAGE_DROP_CONTEXT => {
                self.voltage_drop_context(params)?;
            }
            board::placement_report::PLACEMENT_REPORT => {
                self.placement_report_query(params)?;
            }
            board::statistics::STATISTICS => {
                self.statistics_query(params)?;
            }
            board::swap_proposal::PROPOSE_SWAPS => {
                self.propose_swaps_query(params)?;
            }
            board::placement_forces::PLACEMENT_FORCES => {
                self.placement_forces_query(params)?;
            }
            board::mass::BOARD_MASS => {
                self.board_mass_query(params)?;
            }
            board::model_states::INSPECT_MODEL_STATES => {
                self.inspect_model_states(params)?;
            }
            board::route_length::MEASURE_ROUTES => {
                self.measure_routes_query(params)?;
            }
            board::matching_groups::report::REPORT => {
                self.matching_group_report(params)?;
            }
            board::route_length::MEASURE_SIGNAL_PATH => {
                self.measure_signal_path_query(params)?;
            }
            board::impedance::ESTIMATE_IMPEDANCE => {
                self.estimate_impedance_query(params)?;
            }
            board::impedance::SOLVE_ROUTED_NET => {
                self.solve_routed_net_query(params)?;
            }
            board::route::PLAN_ROUTE => {
                self.route_plan_query(params)?;
            }
            CHECK_HEIGHTS => {
                self.height_check(params)?;
            }
            board::route_quality::ROUTE_QUALITY => {
                self.route_quality_query(params)?;
            }
            CHECK_ASSEMBLY => {
                self.assembly_check(params)?;
            }
            board::drc::capability::CHECK_CAPABILITY => {
                self.capability_report(params)?;
            }
            EXPORT_FABRICATION => {
                self.export_fabrication(params)?;
            }
            EXPORT_TEST_POINT_PLOT => {
                self.test_point_plot(params)?;
            }
            EXPORT_TEST_POINTS => {
                self.test_point_report(params, false)?;
            }
            INSPECT_PAD_OPENINGS => {
                self.pad_opening_report(params)?;
            }
            EXPORT_ASSEMBLY => {
                self.assembly_report(params)?;
            }
            board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING => {
                self.assembly_drawing_report(params)?;
            }
            board::dxf::EXPORT_DXF => {
                self.dxf_report(params)?;
            }
            board::fabrication::drawing::EXPORT_FABRICATION_DRAWING => {
                self.fabrication_drawing_report(params)?;
            }
            board::specctra::EXPORT_SPECCTRA_DSN => {
                self.specctra_dsn_report(params)?;
            }
            board::easyeda_export::EXPORT_EASYEDA_PRO => {
                self.easyeda_pro_report(params)?;
            }
            board::idf::EXPORT_IDF => {
                self.idf_report(params)?;
            }
            board::fabrication::ipc2581::EXPORT_IPC2581 => {
                self.ipc2581_report(params)?;
            }
            netlist::EXPORT_BOARD_NETLIST => {
                if params["dry_run"].as_bool() == Some(true) {
                    self.board_netlist_report(params)?;
                } else {
                    self.export_board_netlist(params)?;
                }
            }
            board::fabrication::review::connectivity::CHECK_CONNECTIVITY => self.validate_fabrication_connectivity(params)?,
            CHECK_OUTPUT_ORIGINS => {
                self.check_output_origins_report(params)?;
            }
            SET_COPPER_LOCKED => self.set_copper_locked(params)?,
            SET_TEST_POINT => self.set_test_point(params)?,
            CHOOSE_TEST_POINTS => {
                self.choose_test_points(params)?;
            }
            SET_VIA_PROTECTION => self.set_via_protection(params)?,
            board::drc::waivers::WAIVE_FINDING => self.waive_finding(params)?,
            board::drc::waivers::REMOVE_WAIVER => self.remove_waiver(params)?,
            MERGE_TRACKS => {
                self.merge_tracks(params)?;
            }
            SET_VIA_STITCH_GROUP => self.set_via_stitch_group(params)?,
            REMOVE_STITCH_GROUP => self.remove_stitch_group(params)?,
            FENCE_ROUTE => {
                self.fence_route(params)?;
            }
            STITCH_ZONES => {
                self.stitch_zones(params)?;
            }
            REPLACE_TRACK_PATH => {
                self.replace_track_path(params)?;
            }
            SET_PROPERTY => {
                self.set_property(params)?;
            }
            board::radius_route::ROUTE_RADIUS | board::circular_guide::ROUTE_GUIDE => {
                self.route_radius(
                    if id == board::circular_guide::ROUTE_GUIDE { board::circular_guide::ROUTE_GUIDE } else { board::radius_route::ROUTE_RADIUS },
                    params,
                )?;
            }
            STRAIGHTEN_TRACKS => {
                self.straighten_tracks(params)?;
            }
            WIDEN_NECKS => {
                self.widen_necks(params)?;
            }
            TUNE_TRACK_LENGTH => {
                self.validate_project_command(id, params)?;
                self.tune_track_length(params)?;
            }
            TUNE_PAIR_LENGTH => {
                self.validate_project_command(id, params)?;
                self.tune_pair_length(params)?;
            }
            PROPOSE_PARALLEL_RUN_FIX => {
                self.validate_project_command(id, params)?;
                self.propose_parallel_run_fix(params)?;
            }
            ROUTE_PAIR => {
                self.validate_project_command(id, params)?;
                self.route_pair(params)?;
            }
            ROUTE_BUNDLE => {
                self.validate_project_command(id, params)?;
                self.route_bundle(params)?;
            }
            UNROUTE_CONNECTION => {
                self.unroute_connection(params)?;
            }
            GLOSS_TRACKS => {
                self.gloss_tracks(params)?;
            }
            RETRACE_TRACKS => {
                self.retrace_tracks(params)?;
            }
            UNROUTE_PART => {
                self.unroute_part(params)?;
            }
            ESCAPE_PADS | FANOUT_PADS => {
                self.plan_pads(id, params)?;
            }
            ADD_TRACKS | ADD_VIA | ADD_VIA_ARRAY | MOVE_TRACKS | RESHAPE_TRACKS | SET_TRACK_WIDTH | SET_VIA_NET | SET_VIA_SIZE | SET_VIA_SPAN
            | DELETE_TRACKS => {
                self.edit_tracks(id, params)?;
            }
            "edit.undo" => self.step(false),
            "edit.redo" => self.step(true),
            _ => return Err(CommandError::Unknown(id.to_owned())),
        }
        if replaces_project(id) {
            self.project_replaced = true;
        }
        Ok(self.revision)
    }

    /// Borrow the current project or report that the command has no target.
    fn open_project(&self) -> Result<&Project, CommandError> {
        self.project.as_deref().ok_or_else(|| CommandError::Unavailable("no project is open".to_owned()))
    }

    /// Add a new part or an unplaced unit from validated parameters at the caller's revision.
    /// An existing part retains its shared fields and package; only the new drawing is allocated.
    /// Reserve above the allocation watermark and runtime revision so undo cannot recycle it.
    /// Exact wire contacts connect; a two-pin placement on a straight run inserts the part.
    /// Pins landing on other pins connect as the `connect_pins` and `join_nets` parameters say.
    /// Explicit native selections reject conflicting pinned content. Calls omitting all
    /// selection qualifiers retain the compatibility behavior of reusing saved definitions.
    /// Placing a version-5 or later symbol adopts current project storage in the same undoable edit.
    /// Returns the ordinal of the placed symbol once the edit has committed.
    fn place_symbol(&mut self, definition: Arc<SymbolDefinition>, params: &Value) -> Result<u64, CommandError> {
        self.place_symbol_from(definition, params, false)
    }

    /// Place a unit from a library or catalog and return its ordinal. New components start without
    /// BOM-only parts; another unit of an existing component retains that component's attachments.
    /// Pass `catalog` when `definition` was resolved from the loaded libraries: the edit then
    /// commits through [`Self::change_from_catalog`] and not [`Self::change`].
    fn place_symbol_from(&mut self, definition: Arc<SymbolDefinition>, params: &Value, catalog: bool) -> Result<u64, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        limits::check("symbols", MAX_SYMBOLS, project.all_symbols().count() + 1).map_err(CommandError::CapExceeded)?;
        // A project keeps one copy per library, ID and revision: reuse the one it already saves.
        let same = |saved: &&Arc<SymbolDefinition>| {
            (&saved.library, &saved.id, saved.revision()) == (&definition.library, &definition.id, definition.revision())
        };
        let definition = match project.components.values().map(|component| &component.definition).find(same) {
            Some(saved)
                if (params.get("library").is_some() || params.get("definition_digest").is_some())
                    && !library::sources::matches_pinned(saved, &definition) =>
            {
                return Err(CommandError::InvalidParams("symbol identity/revision conflicts with its pinned project copy".into()));
            }
            Some(saved) => saved.clone(),
            None => definition,
        };
        let unit = params["unit"].as_str().unwrap_or(definition.unit_id()).to_owned();
        let unit_index = definition
            .units
            .iter()
            .position(|drawing| drawing.unit_id() == unit)
            .ok_or_else(|| CommandError::NotFound("unknown symbol unit".into()))?;
        let defaults = definition.defaults.clone().unwrap_or_default();
        let ordinal = self.next_object_id()?;
        let existing = params.get("component").and_then(Value::as_str).and_then(|id| schematic::wiring::parse_id(id, "component-"));
        let component = if let Some(id) = existing {
            if project.units.contains_key(&(id, unit.clone())) {
                return Err(CommandError::InvalidParams("part unit is already placed".into()));
            }
            project.components.get(&id).ok_or_else(|| CommandError::NotFound("unknown part instance".into()))?.clone()
        } else {
            let mut reference_number = project
                .components
                .values()
                .filter(|component| component.definition.reference_prefix == definition.reference_prefix)
                .map(|component| component.reference_number)
                .max()
                .unwrap_or_default()
                + 1;
            // An edited reference may already use the next automatic one, such as R1 renamed to R2.
            let shown: std::collections::BTreeSet<String> = project.components.values().map(|component| component.reference.clone()).collect();
            while shown.contains(&format!("{}{reference_number}", definition.reference_prefix)) {
                reference_number += 1;
            }
            if reference_number > MAX_REFERENCE_NUMBER {
                return Err(CommandError::CapExceeded("no more reference numbers are available for this symbol type".to_owned()));
            }
            if let Some(value) = params.get("value") {
                schematic::check_value(value.as_str().unwrap_or_default()).map_err(CommandError::InvalidParams)?;
            }
            PartInstance {
                ordinal,
                definition: definition.clone(),
                reference_number,
                reference: format!("{}{reference_number}", definition.reference_prefix),
                designator_locked: false,
                value: params["value"].as_str().unwrap_or(definition.default_value()).to_owned(),
                metadata: defaults.metadata,
                simulation_source: None,
                part: None,
                no_connects: BTreeMap::new(),
                alternates: Vec::new(),
                bom_parts: Vec::new(),
            }
        };
        let component_id = component.ordinal;
        let mut project = project.clone();
        if definition.format_version >= 5 && !project.supports_pin_function_storage() {
            if project.layout.is_none() || project.numeric_id_high_water.is_none() {
                project = project.with_board_folders(project.layout_root().unwrap_or(".")).map_err(CommandError::InvalidParams)?;
            }
            if !project.has_sheet_occurrences() {
                project = project.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        Arc::make_mut(&mut project.components).insert(component_id, component);
        Arc::make_mut(&mut project.units).insert((component_id, unit.clone()), ordinal);
        Arc::make_mut(&mut project.sheet_mut().symbols).push(SymbolPlacement {
            unit,
            unit_index,
            definition,
            ordinal,
            component: component_id,
            position: Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() },
            field_layout: defaults.field_layout,
            rotation: (params["rotation"].as_u64().unwrap_or_default() / 90) as u8,
            mirrored: false,
        });
        project.sheet_mut().connectivity = Arc::default();
        let project = project.healed(self.open_project()?, self.revision(), wire::Healing::from_params(params))?;
        if catalog {
            self.change_from_catalog(project)?
        } else {
            self.change(project)?
        }
        Ok(ordinal)
    }

    /// Move a placement as one undo step, retaining connections by default. With `disconnect`,
    /// leave old routes at their original coordinates; destination contacts still connect.
    /// Optional rotation is absolute degrees and commits with movement in that same undo step.
    fn move_symbol(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let index = params["symbol"]
            .as_str()
            .and_then(schematic::parse_symbol_id)
            .and_then(|id| project.symbol_index(id))
            .ok_or_else(|| CommandError::NotFound("symbol does not exist".to_owned()))?;
        let position = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let rotation = params["rotation"].as_u64().map(|degrees| (degrees / 90) as u8).unwrap_or(project.symbols[index].rotation);
        if project.symbols[index].position != position || project.symbols[index].rotation != rotation {
            let next = project.transformed_symbol(
                &project.symbols[index].id(),
                position,
                Some(rotation),
                None,
                params["disconnect"].as_bool().unwrap_or(false),
                self.revision(),
                wire::Healing::from_params(params),
            )?;
            self.change(next)?;
        }
        Ok(())
    }

    /// Find the placed symbol named by the `symbol` parameter.
    fn symbol_param(project: &Project, params: &Value) -> Result<usize, CommandError> {
        params["symbol"]
            .as_str()
            .and_then(schematic::parse_symbol_id)
            .and_then(|id| project.symbol_index(id))
            .ok_or_else(|| CommandError::NotFound("symbol does not exist".to_owned()))
    }

    /// Turn a symbol a quarter turn counterclockwise, or clockwise when `clockwise` is set, retaining exact naming contacts.
    /// Explicit wire endpoints follow their pins without rewriting authored route bends, except
    /// that a wire passing a fixed label or power pin keeps its old route to it.
    fn rotate_symbol(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let index = Self::symbol_param(project, params)?;
        let symbol = &project.symbols[index];
        let next = project.retained_symbol_pose(
            index,
            symbol.position,
            schematic::QuarterTurn::from_params(params).turns(symbol.rotation),
            symbol.mirrored,
            self.revision(),
            wire::Landing::from_params(params),
        )?;
        self.change(next)?;
        Ok(())
    }

    /// Reflect a symbol about its center across one screen axis. The transform composes with the
    /// current quarter-turn rotation and retains exact naming contacts; explicit wire endpoints
    /// follow their terminal identities without rewriting authored route bends, except that a
    /// wire passing a fixed label or power pin keeps its old route to it. Applying the same axis
    /// twice restores the original pose.
    fn mirror_symbol(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let index = Self::symbol_param(project, params)?;
        let axis = params["axis"]
            .as_str()
            .and_then(schematic::MirrorAxis::parse)
            .ok_or_else(|| CommandError::InvalidParams("mirror axis must be horizontal or vertical".into()))?;
        let symbol = &project.symbols[index];
        let (rotation, mirrored) = schematic::mirror_pose(symbol.rotation, symbol.mirrored, axis);
        let next = project.retained_symbol_pose(index, symbol.position, rotation, mirrored, self.revision(), wire::Landing::from_params(params))?;
        self.change(next)?;
        Ok(())
    }

    /// Remove a unit and its wires, or with `keep_wires` keep those wires ending at the former
    /// pins as free endpoints. Retiring the last unit keeps an accepted footprint
    /// for review or removes an unaccepted placement if unlocked. Undo restores the snapshot.
    fn delete_symbol(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let index = Self::symbol_param(project, params)?;
        let symbol = project.symbols[index].clone();
        let ordinal = symbol.ordinal;
        let mut project = project.clone();
        if params["keep_wires"].as_bool().unwrap_or(false) {
            self.free_wire_ends(&mut project, |symbol| symbol == ordinal)?;
        }
        Arc::make_mut(&mut project.sheet_mut().symbols).remove(index);
        Arc::make_mut(&mut project.sheet_mut().wires).retain(|wire| wire.terminals().iter().all(|terminal| terminal.symbol != ordinal));
        project.prune_junctions();
        Arc::make_mut(&mut project.units).remove(&(symbol.component, symbol.unit.clone()));
        if !project.all_symbols().any(|other| other.component == symbol.component) {
            project.retire_components([symbol.component])?;
        }
        project.sheet_mut().connectivity = Arc::default();
        self.change(project)?;
        Ok(())
    }

    /// Validate a symbol-field or net-label transaction in a disposable session. Return complete
    /// proposed document changes without publishing state or history. Newly allocated net and
    /// capture identities are provisional; a later Apply allocates its own identities.
    /// Ordinary validation precedes encoding; native size limits can still refuse the preview.
    /// An edit that publishes nothing changes no document, so it skips both project encodes.
    /// A previewed edit that would leave a named net unnamed adds `net_names_lost`.
    fn preview_edit(&self, id: &str, params: &Value) -> Result<Value, CommandError> {
        let mut candidate = Self { project: self.project.clone(), revision: self.revision, ..Self::default() };
        let mut params = params.clone();
        params["dry_run"] = json!(false);
        candidate.apply(id, &params)?;
        let unchanged = matches!((&candidate.project, &self.project), (Some(after), Some(before)) if Arc::ptr_eq(after, before));
        if unchanged && candidate.revision == self.revision {
            return Ok(json!({"revision":self.revision,"provisional":true,"changes":[]}));
        }
        let before =
            persistence::encode_documents(self.snapshot().ok_or_else(|| CommandError::Unavailable("Create or open a project first.".into()))?)
                .map_err(CommandError::InvalidParams)?;
        let after =
            persistence::encode_documents(candidate.snapshot().ok_or_else(|| CommandError::Unavailable("Create or open a project first.".into()))?)
                .map_err(CommandError::InvalidParams)?;
        let paths: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
        let mut changes = Vec::new();
        for path in paths {
            if before.get(path) != after.get(path) {
                let text = |documents: &persistence::Documents| {
                    documents
                        .get(path)
                        .map(|bytes| std::str::from_utf8(bytes).map(str::to_owned))
                        .transpose()
                        .map_err(|error| CommandError::InvalidParams(error.to_string()))
                };
                changes.push(json!({"path":path,"before":text(&before)?,"after":text(&after)?}));
            }
        }
        let mut reply = json!({"revision":self.revision,"provisional":true,"changes":changes});
        candidate.attach_net_names_lost(&mut reply);
        Ok(reply)
    }

    /// Set component-owned fields through a placed unit. Reference and value are each optional:
    /// an omitted one keeps its current text and is not revalidated, so a value-only edit needs
    /// no current reference. A request naming none of [`SYMBOL_FIELD_EDITS`] is `InvalidParams`
    /// and changes nothing. A changed reference must be unique across components (and fails
    /// validation if another component already shows it), while supplying the component's existing
    /// reference unchanged is accepted even when that reference is currently duplicated; supplied
    /// fields are bounded single-line text. Optional orientation and center axes
    /// change in the same transaction; omitted placement fields retain their values. Center changes
    /// share Move Symbol's exact contacts and optional healing, preserving attached wires.
    /// Orientation changes retain naming-terminal contacts without rewriting authored bends.
    /// Optional metadata replaces component fields/attributes and optional field layout replaces
    /// only this unit's text appearance. Omission preserves either. Invalid/dangling fields or
    /// board exclusion of a legacy placed component reject every accompanying change.
    /// With an accepted baseline, exclusion stages a reviewed physical removal.
    /// The optional designator lock protects automatic annotation, not a ban on explicit
    /// reference edits. Successful Apply does not guarantee the later native Save fits its limits.
    /// Validation/contact failures reject the entire edit; unchanged edits are no-ops.
    fn set_symbol_fields(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        if !SYMBOL_FIELD_EDITS.iter().any(|name| params.get(*name).is_some_and(|value| !value.is_null() || *name == "simulation_source")) {
            return Err(CommandError::InvalidParams(format!(
                "`{SET_SYMBOL_FIELDS}` needs at least one of {}",
                SYMBOL_FIELD_EDITS.map(|name| format!("`{name}`")).join(", ")
            )));
        }
        let project = self.open_project()?;
        let index = Self::symbol_param(project, params)?;
        let component =
            project.component(&project.symbols[index]).ok_or_else(|| CommandError::InvalidParams("symbol has no component".to_owned()))?;
        let supplied_reference = params.get("reference").and_then(Value::as_str).map(|text| text.trim().to_owned());
        let supplied_value = params.get("value").and_then(Value::as_str).map(|text| text.trim().to_owned());
        let reference = supplied_reference.clone().unwrap_or_else(|| component.reference.clone());
        let mut value = supplied_value.clone().unwrap_or_else(|| component.value.clone());
        let designator_locked = params.get("designator_locked").and_then(Value::as_bool).unwrap_or(component.designator_locked);
        let introduced_lock = designator_locked && !component.designator_locked;
        let mut part_selection = component.part.clone();
        if value != component.value
            && let Some(selection) = &mut part_selection
            && let Some(canonical) = selection.set_primary_value(&value).map_err(CommandError::InvalidParams)?
        {
            value = canonical;
        }
        if supplied_reference.is_some() {
            schematic::check_reference(&reference).map_err(CommandError::InvalidParams)?;
            if reference != component.reference {
                project.check_reference_available(component.ordinal, &reference)?;
            }
        }
        if supplied_value.is_some() {
            schematic::check_value(&value).map_err(CommandError::InvalidParams)?;
        }
        let rotation = params["rotation"].as_u64().map_or(project.symbols[index].rotation, |degrees| (degrees / 90) as u8);
        let original_position = project.symbols[index].position;
        let position = Point {
            x_nm: params["x_nm"].as_i64().unwrap_or(original_position.x_nm),
            y_nm: params["y_nm"].as_i64().unwrap_or(original_position.y_nm),
        };
        let metadata = params
            .get("metadata")
            .map(|v| serde_json::from_value::<schematic::fields::Metadata>(v.clone()))
            .transpose()
            .map_err(|e| CommandError::InvalidParams(e.to_string()))?
            .unwrap_or_else(|| component.metadata.clone());
        metadata.validate().map_err(CommandError::InvalidParams)?;
        if metadata.attributes.exclude_from_board
            && project.board.baseline.is_none()
            && project.board.footprints().iter().any(|f| f.component == component.ordinal)
        {
            return Err(CommandError::InvalidParams("Remove the component's board footprint before excluding it from the board.".into()));
        }
        let simulation_source = if let Some(value) = params.get("simulation_source") {
            if !component.definition.simulation.as_ref().is_some_and(|binding| binding.model.is_source()) {
                return Err(CommandError::InvalidParams("The symbol does not declare an independent simulation source.".into()));
            }
            serde_json::from_value::<Option<schematic::source::SourceSettings>>(value.clone())
                .map_err(|error| CommandError::InvalidParams(error.to_string()))?
        } else {
            component.simulation_source
        };
        let field_layout = params
            .get("field_layout")
            .map(|v| serde_json::from_value::<schematic::fields::Layouts>(v.clone()))
            .transpose()
            .map_err(|e| CommandError::InvalidParams(e.to_string()))?
            .unwrap_or_else(|| project.symbols[index].field_layout.clone());
        schematic::fields::validate_layouts(&field_layout, &metadata).map_err(CommandError::InvalidParams)?;
        if component.reference == reference
            && component.value == value
            && component.designator_locked == designator_locked
            && component.part == part_selection
            && component.metadata == metadata
            && component.simulation_source == simulation_source
            && project.symbols[index].field_layout == field_layout
            && project.symbols[index].rotation == rotation
            && position == original_position
        {
            return Ok(());
        }
        let names_changed = component.reference != reference || (component.value != value && component.definition.power_terminal().is_some());
        let mut component = component.clone();
        component.reference = reference;
        component.value = value;
        component.designator_locked = designator_locked;
        component.part = part_selection;
        component.metadata = metadata;
        component.simulation_source = simulation_source;
        // The new Value is in place before the pose, so that a renamed power symbol is reviewed under
        // the name it ends up with.
        let mut valued = project.clone();
        Arc::make_mut(&mut valued.components).insert(component.ordinal, component);
        // Landing review needs fresh names before the edit commits. Otherwise let wire healing
        // reuse the original connectivity when moving a part leaves its connections unchanged.
        if names_changed && (position != original_position || project.symbols[index].rotation != rotation) {
            valued.named_graph = Arc::default();
            valued.sheet_mut().connectivity = Arc::default();
        }
        let mut next = if position != original_position {
            valued.transformed_symbol(
                &project.symbols[index].id(),
                position,
                Some(rotation),
                None,
                false,
                self.revision(),
                wire::Healing::from_params(params),
            )?
        } else if project.symbols[index].rotation != rotation {
            let landing = wire::Landing::from_params(params);
            valued.retained_symbol_pose(index, position, rotation, project.symbols[index].mirrored, self.revision(), landing)?
        } else {
            valued
        };
        let symbol = &mut Arc::make_mut(&mut next.sheet_mut().symbols)[index];
        symbol.field_layout = field_layout;
        if introduced_lock {
            next.prepare_designator_metadata().map_err(CommandError::InvalidParams)?;
        }
        self.change(next)?;
        Ok(())
    }

    /// Place one footprint per component, pinning its exact physical definition and validating
    /// the terminal-to-pad bijection before changing state. Legacy two-pad callers retain their
    /// original encoding. Supplying both mapping forms, an incomplete mapping, or a placement
    /// that disagrees with an existing independent assignment is refused, as is a placement
    /// whose pads would join two nets (the rule footprint moves apply).
    fn place_footprint(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let index = Self::symbol_param(project, params)?;
        let component = project.symbols[index].component;
        if project.components.get(&component).is_some_and(|c| c.metadata.attributes.exclude_from_board) {
            return Err(CommandError::InvalidParams("This component is excluded from the board.".into()));
        }
        let symbol = Arc::clone(&project.symbols[index].definition);
        let position = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
        let id = params["definition"].as_str().unwrap_or_default();
        if params.get("mapping").is_some() && params.get("pin_1_pad").is_some() {
            return Err(CommandError::InvalidParams("supply mapping or pin_1_pad, not both".into()));
        }
        let mapping = if let Some(value) = params.get("mapping") {
            board::parse_mapping(value).ok_or_else(|| CommandError::InvalidParams("invalid terminal-to-pad mapping".into()))?
        } else {
            let first = params["pin_1_pad"].as_u64().ok_or_else(|| CommandError::InvalidParams("supply mapping or pin_1_pad".into()))? as u8;
            BTreeMap::from([("1".into(), first.to_string().into()), ("2".into(), (3 - first).to_string().into())])
        };
        let mut project = project.clone();
        let mut footprint = Footprint::new(self.next_object_id()?, component, 0, position);
        if id == FOOTPRINT_DEFINITION {
            if !symbol.fits_two_pad_footprint() {
                return Err(CommandError::InvalidParams("the two-pad footprint only fits symbols with exactly pins 1 and 2".into()));
            }
            let first = mapping.get("1").and_then(|pad| pad.first()).and_then(|pad| pad.parse::<u8>().ok()).filter(|pad| (1..=2).contains(pad));
            let Some(first) = first.filter(|pad| mapping.len() == 2 && mapping.get("2") == Some(&(3 - pad).to_string().into())) else {
                return Err(CommandError::InvalidParams("legacy footprint requires an exact two-pad bijection".into()));
            };
            footprint.pin_1_pad = first;
        } else {
            let definition =
                board::definition::basic_components(id).ok_or_else(|| CommandError::InvalidParams("unavailable footprint definition".into()))?;
            let key = definition.key();
            if project.board.definitions.get(&key).is_some_and(|pinned| pinned.as_ref() != definition.as_ref()) {
                return Err(CommandError::InvalidParams("footprint identity/revision conflicts with its pinned copy".into()));
            }
            footprint.library = Some(definition.library.clone());
            footprint.definition.clone_from(&definition.id);
            footprint.definition_revision = definition.revision;
            footprint.mapping = Some(mapping);
            Arc::make_mut(&mut project.board).definitions.insert(key, definition);
        }
        if !project.board.mapping_valid(&footprint, &symbol) {
            return Err(CommandError::InvalidParams("footprint pads must map exactly once to every symbol terminal".into()));
        }
        if project
            .board
            .assignments
            .get(&component)
            .is_some_and(|a| footprint.key() != Some(a.key()) || footprint.mapping.as_ref() != Some(&a.mapping))
        {
            return Err(CommandError::InvalidParams("placement conflicts with the pinned assignment; use pcb.place_assigned_footprint".into()));
        }
        let placed = std::collections::BTreeSet::from([format!("footprint-{}", footprint.id)]);
        Arc::make_mut(&mut project.board).append(footprint).map_err(|error| CommandError::InvalidParams(error.into()))?;
        board::assignment::refuse_placement_short(&project, &placed)?;
        self.change(project)?;
        Ok(())
    }

    /// Add one wire and undo step after validating both terminals against the current project.
    /// The wire takes a route clear of other nets' pins and wires, or the edit is refused.
    /// The request checks are shared with `schematic.route_wire` ([`Project::new_pin_wire`]).
    fn connect_pins(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let mut terminals = project.new_pin_wire(params)?;
        terminals.sort_unstable();
        let bends = phase_timing::timed("route", || project.pin_route(terminals))?;
        let ordinal = self.next_object_id()?;
        let project = phase_timing::timed("edit", || {
            let mut project = project.clone();
            Arc::make_mut(&mut project.sheet_mut().wires).push(Wire {
                ordinal,
                endpoints: terminals.map(WireEndpoint::Terminal),
                bends,
                locked: false,
            });
            project.sheet_mut().connectivity = Arc::default();
            project
        });
        phase_timing::timed("change", || self.change(project))?;
        Ok(())
    }

    /// Reserve above both the monotonic allocation watermark and runtime revision. The candidate
    /// transaction records the reservation only on success; stale/invalid requests allocate nothing.
    fn next_object_id(&self) -> Result<u64, CommandError> {
        self.revision
            .max(self.project.as_ref().map_or(0, |project| project.allocation_high_water()))
            .checked_add(1)
            .filter(|id| *id <= MAX_OBJECT_ID)
            .ok_or_else(|| CommandError::CapExceeded("project has exhausted its object IDs".to_owned()))
    }

    /// Reject an edit prepared against a project state that has since changed.
    fn check_revision(&self, params: &Value) -> Result<(), CommandError> {
        if params["expected_revision"].as_u64() != Some(self.revision) {
            return Err(CommandError::StaleRevision { current: self.revision });
        }
        Ok(())
    }

    /// Report a stale `expected_revision` before any other check of a command that takes one:
    /// those checks would judge the parameters against a state the caller has not seen. A
    /// missing or malformed revision is left to parameter validation. Route planning retains
    /// its public stale plan outcome and its existing validation order.
    fn refuse_stale(&self, id: &str, params: &Value) -> Result<(), CommandError> {
        if id == board::route::PLAN_ROUTE {
            return Ok(());
        }
        let takes_revision = command(id).is_some_and(|command| command.params.iter().any(|param| param.name == EXPECTED_REVISION.name));
        let parse = if matches!(id, INSPECT_JUNCTION | DETACH_JUNCTION_BRANCH) { junction_revision } else { Value::as_u64 };
        match params.get(EXPECTED_REVISION.name).and_then(parse) {
            Some(expected) if takes_revision && expected != self.revision => Err(CommandError::StaleRevision { current: self.revision }),
            _ => Ok(()),
        }
    }

    /// Prepare an ordinary edit without allowing it to regenerate teardrops.
    /// Adopt required no-connect metadata; lock-introducing edits prepare their own metadata.
    /// Drop memberships of removed part instances; skip that scan when the part map is unchanged.
    fn prepare_change(&self, project: Project) -> Result<board::relations::Prepared, CommandError> {
        let prepared = self.prepare_with(project, &board::relations::RelationInput::default())?;
        prepared.disclosure.require_no_decisions()?;
        Ok(prepared)
    }

    /// Run the same transaction preparation on an immutable source, including on a worker.
    pub(crate) fn prepare_snapshot_change(source: &package_completion::ProjectEditSource, project: Project) -> Result<(Project, u64), CommandError> {
        Self::prepare_change_from_snapshot(
            Some(&source.snapshot),
            source.revision(),
            source.defer_net_reconciliation,
            source.relation_stage,
            project,
            Project::reconcile_nets,
            board::relations::Disclosure::require_no_decisions,
        )
    }

    /// The one preparation for a detached candidate that a deferred job publishes directly
    /// (footprint revision, package completion, track merge). It validates and reconciles the
    /// candidate against a captured immutable snapshot, so it can run off the editor thread
    /// without mutating session state, then runs the Outer relation finalization of
    /// `prepare_with` and the size check. A deferred job carries no review token, so `refuse`
    /// must reject any staged loss or remap before the candidate is encoded or published.
    pub(crate) fn prepare_change_from_snapshot(
        source: Option<&Arc<Project>>,
        revision: u64,
        defer_net_reconciliation: bool,
        relation_stage: board::relations::RelationStage,
        project: Project,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
        refuse: impl FnOnce(&board::relations::Disclosure) -> Result<(), CommandError>,
    ) -> Result<(Project, u64), CommandError> {
        Self::prepare_change_from_snapshot_with_contacts(source, revision, defer_net_reconciliation, relation_stage, project, reconcile, refuse, None)
    }

    /// Variant of [`Self::prepare_change_from_snapshot`] that passes precomputed final copper
    /// contacts from a budgeted `CopperEditJob` into relation island checking.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_change_from_snapshot_with_contacts(
        source: Option<&Arc<Project>>,
        revision: u64,
        defer_net_reconciliation: bool,
        relation_stage: board::relations::RelationStage,
        project: Project,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
        refuse: impl FnOnce(&board::relations::Disclosure) -> Result<(), CommandError>,
        contacts: Option<board::relations::islands::Contacts<'_>>,
    ) -> Result<(Project, u64), CommandError> {
        use board::relations::{RelationInput, RelationStage};
        let (mut project, highest) = Self::prepare_core_from_snapshot(source, defer_net_reconciliation, project, reconcile)?;
        let outer = relation_stage == RelationStage::Outer;
        if outer {
            let previous = source.map(Arc::as_ref).filter(|p| p.same_document(&project));
            refuse(&Self::finalize_relations_with_contacts(
                previous,
                &mut project,
                (revision + 1).max(highest),
                &RelationInput::default(),
                contacts,
                false,
            )?)?;
        }
        Self::check_snapshot_size(source.map(Arc::as_ref), &project, outer)?;
        if Self::needs_directives_size_check(source.map(Arc::as_ref), &project) {
            let checked = Arc::new(project);
            persistence::check_documents_size(checked.clone()).map_err(CommandError::InvalidParams)?;
            project = Arc::unwrap_or_clone(checked);
        }
        Ok((project, highest))
    }

    /// Whether the final candidate board requires a native board document size check.
    /// Copper, package maps, test-point marks and board relations can exhaust the native document byte limit.
    pub(crate) fn needs_board_size_check(source: Option<&Project>, project: &Project) -> bool {
        Self::needs_board_size_check_for(source, project, true)
    }

    /// Decide whether a changed board needs the native byte-size check. Beyond routed copper,
    /// package mapping, test points and relations, nonempty reference intent also triggers the
    /// check: the persisted `reference_intent` object changes board bytes without any copper.
    fn needs_board_size_check_for(source: Option<&Project>, project: &Project, relations: bool) -> bool {
        source.is_none_or(|previous| !Arc::ptr_eq(&previous.board, &project.board))
            && (!project.board.tracks.is_empty()
                || !project.board.vias.is_empty()
                || !project.board.arcs.is_empty()
                || !project.board.assignments.is_empty()
                || project.board.footprints().iter().any(|footprint| footprint.mapping.is_some())
                || project.board.has_test_points()
                || !project.board.reference_intent.is_empty()
                || relations && project.board.relations.is_some())
    }

    /// Recheck native document and folder limits when directives or their registry change.
    /// Reconciliation can add a review flag or grow the registry after geometry preflight,
    /// even if a previous split already flagged the directive.
    fn needs_directives_size_check(source: Option<&Project>, project: &Project) -> bool {
        !project.schematic_directives.is_empty()
            && source.is_none_or(|old| {
                !Arc::ptr_eq(&old.schematic_directives, &project.schematic_directives) || !Arc::ptr_eq(&old.net_registry, &project.net_registry)
            })
    }

    /// Copper, package maps, test-point marks and (when finalized) relations can exhaust the
    /// native board document even before the record-count limits. Check the changed board
    /// before publishing snapshot or history.
    fn check_snapshot_size(source: Option<&Project>, project: &Project, relations: bool) -> Result<(), CommandError> {
        if Self::needs_board_size_check_for(source, project, relations) {
            persistence::check_board_document_size(project).map_err(CommandError::InvalidParams)
        } else {
            board::zones::validate(project).map_err(CommandError::InvalidParams)?;
            board::teardrop::validate(project).map_err(CommandError::InvalidParams)
        }
    }

    /// Outer relation finalization shared by `prepare_with` and deferred jobs: verify relation
    /// references on the reconciled candidate against its base, then recheck the native guards
    /// that relation edits report with their own reasons.
    fn finalize_relations(
        previous: Option<&Project>,
        project: &mut Project,
        revision: u64,
        input: &board::relations::RelationInput,
    ) -> Result<board::relations::Disclosure, CommandError> {
        Self::finalize_relations_with_contacts(previous, project, revision, input, None, false)
    }

    /// Finalize relation verification, locked-track checks, and the teardrop guard on a
    /// prepared snapshot, optionally reusing precomputed copper-contact islands from a
    /// budgeted edit job instead of rebuilding them on the commit thread.
    pub(crate) fn finalize_relations_with_contacts(
        previous: Option<&Project>,
        project: &mut Project,
        revision: u64,
        input: &board::relations::RelationInput,
        contacts: Option<board::relations::islands::Contacts<'_>>,
        allow_regeneration: bool,
    ) -> Result<board::relations::Disclosure, CommandError> {
        use board::relations;
        // Only the outer candidate has all drawings and footprint poses in their final locations.
        if let Some(previous) = previous {
            board::plane_zone::sync_tied_zones(previous, project)?;
        }
        let had_relations = previous.is_some_and(|p| p.board.relations.is_some());
        let disclosure = if had_relations || project.board.relations.is_some() || !input.choices.is_empty() || input.review {
            relations::verify_final_with_contacts(previous, project, revision, input, contacts)?
        } else {
            relations::Disclosure::default()
        };
        if (had_relations || project.board.relations.is_some())
            && let Some(previous) = previous
        {
            board::track::protect_locked(previous, project)?;
            if !allow_regeneration
                && !previous.board.teardrops.is_empty()
                && !Arc::ptr_eq(&previous.board, &project.board)
                && previous.board.teardrops == project.board.teardrops
                && Self::teardrop_surroundings_changed(previous, project)
            {
                return Err(CommandError::Unavailable(board::teardrop::UNSUPPORTED.into()));
            }
        }
        Ok(disclosure)
    }

    /// Shared pre-relation preparation and reconciliation against an immutable previous snapshot.
    /// The candidate may not regenerate teardrops.
    fn prepare_core_from_snapshot(
        previous: Option<&Arc<Project>>,
        defer_net_reconciliation: bool,
        project: Project,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
    ) -> Result<(Project, u64), CommandError> {
        #[cfg(test)]
        annotation::tests::count_work(|work| work.preparations += 1);
        #[cfg(test)]
        pin_functions::FULL_PREPARATIONS.set(pin_functions::FULL_PREPARATIONS.get() + 1);
        Self::prepare_change_with_reconcile(previous.map(Arc::as_ref), defer_net_reconciliation, project, false, reconcile)
    }

    /// Validate a private candidate against its source up through net reconciliation, without
    /// the final size and invariant checks. The copper worker that regenerates teardrops selects
    /// the resumable board size check or the batched zone validation itself
    /// (`board::track::preparation`), using [`Self::needs_board_size_check`].
    pub(crate) fn prepare_change_before_regeneration(
        source: Option<&Project>,
        defer_net_reconciliation: bool,
        project: Project,
        allow_regeneration: bool,
    ) -> Result<(Project, u64), CommandError> {
        Self::prepare_change_with_reconcile(source, defer_net_reconciliation, project, allow_regeneration, Project::reconcile_nets)
    }

    /// Shared preparation up through the command's net reconciliation rule.
    fn prepare_change_with_reconcile(
        source: Option<&Project>,
        defer_net_reconciliation: bool,
        mut project: Project,
        allow_regeneration: bool,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
    ) -> Result<(Project, u64), CommandError> {
        phase_timing::timed("pin_bounds", || {
            if !source.is_some_and(|old| Arc::ptr_eq(&old.sheets, &project.sheets)) {
                for (index, sheet) in project.sheets.iter().enumerate() {
                    if source.and_then(|old| old.sheets.get(index)).is_some_and(|old| Arc::ptr_eq(&old.symbols, &sheet.symbols)) {
                        continue;
                    }
                    if let Some(symbol) = sheet.symbols.iter().find(|symbol| !symbol.pins_fit_sheet()) {
                        return Err(CommandError::InvalidParams(format!("{} has a pin outside the schematic bounds", project.reference(symbol))));
                    }
                }
            }
            Ok(())
        })?;
        phase_timing::timed("no_connect", || project.prepare_no_connect_metadata()).map_err(CommandError::InvalidParams)?;
        phase_timing::timed("part_groups", || {
            if !source.is_some_and(|previous| previous.shares_part_instances(&project)) {
                project.prune_part_group_memberships();
            }
        });
        if let Some(previous) = source.filter(|previous| previous.id == project.id) {
            if !Arc::ptr_eq(&previous.board, &project.board)
                && let Some(nets) = project.board.local_nets.without_deleted_objects(&project.board)
            {
                Arc::make_mut(&mut project.board).local_nets = Arc::new(nets);
            }
            board::track::protect_locked(previous, &project)?;
            if !Arc::ptr_eq(&previous.board, &project.board) {
                board::footprint_rule_area::refuse_collapsed_placements(&previous.board, &project.board).map_err(CommandError::InvalidParams)?;
                board::zones::refuse_small_rings(&previous.board, &project.board).map_err(CommandError::InvalidParams)?;
            }
            if !allow_regeneration
                && !previous.board.teardrops.is_empty()
                && !Arc::ptr_eq(&previous.board, &project.board)
                && previous.board.teardrops == project.board.teardrops
                && Self::teardrop_surroundings_changed(previous, &project)
            {
                return Err(CommandError::Unavailable(board::teardrop::UNSUPPORTED.into()));
            }
        }
        // Materialize the legacy board address on the first physical edit, preserving
        // untouched files and keeping the prior representation available to Undo.
        // Reference-only relations do not change physical board state.
        let physical_changed = source.is_some_and(|previous| {
            previous.id == project.id && !Arc::ptr_eq(&previous.board, &project.board) && !previous.board.same_physical(&project.board)
        });
        if physical_changed
            && matches!(project.board.ownership, board::identity::Ownership::Legacy)
            && let Some(target) = project.board_target()
        {
            let registration = board::identity::Registration { id: target.board, name: "Board".into(), file: "board.json".into() };
            // Old files allowed the typed board UUID to equal a sheet UUID. Keep
            // their compatibility encoding rather than rename IDs or save an invalid registry.
            if !registration.id_collides(&project) {
                Arc::make_mut(&mut project.board).ownership = board::identity::Ownership::Explicit(Some(registration));
                project.numeric_id_high_water = Some(project.allocation_high_water());
            }
        }
        project.refresh_board_folder();
        phase_timing::timed("invalidate", || Self::invalidate_derived(source, &mut project));
        let (highest, previous_highest) =
            phase_timing::timed("ids", || (project.highest_id(), source.filter(|old| old.same_document(&project)).map_or(0, Project::highest_id)));
        if project.numeric_id_high_water.is_some()
            || highest != previous_highest
            || phase_timing::timed("component_metadata", || project.components.values().any(|component| !component.metadata.is_empty()))
        {
            project.numeric_id_high_water = Some(project.numeric_id_high_water.unwrap_or(0).max(highest).max(previous_highest));
        }
        if !defer_net_reconciliation {
            phase_timing::timed("reconcile", || reconcile(&mut project, source))?;
        }
        Ok((project, highest))
    }

    /// Drop the candidate's cached project graph when its sheet topology or net presentation
    /// differs from `source`, and also every sheet's connectivity when presentation changed or
    /// either snapshot needs project-wide named resolution (labels, hierarchy, power symbols or
    /// multi-unit parts). A missing source always invalidates.
    fn invalidate_derived(source: Option<&Project>, project: &mut Project) {
        // Whole-project presentation is snapshot-owned. Sheet caches may retain unchanged
        // topology/metadata, but component names and occurrence paths invalidate their labels.
        let topology_changed = source.is_none_or(|old| {
            old.net_scope() != project.net_scope()
                || old.sheets.len() != project.sheets.len()
                || old
                    .sheets
                    .iter()
                    .zip(project.sheets.iter())
                    .any(|(before, after)| before.sheet_id != after.sheet_id || !Arc::ptr_eq(&before.connectivity, &after.connectivity))
        });
        let presentation_changed = source.is_none_or(|old| {
            old.net_scope() != project.net_scope()
                || (!Arc::ptr_eq(&old.components, &project.components)
                    && (old.components.len() != project.components.len()
                        || old.components.iter().any(|(id, part)| {
                            #[cfg(test)]
                            annotation::tests::count_work(|work| work.presentation_parts += 1);
                            project
                                .components
                                .get(id)
                                .is_none_or(|next| part.reference != next.reference || !Arc::ptr_eq(&part.definition, &next.definition))
                        })))
                || old.sheets.iter().map(|s| (s.sheet_id, &s.sheet_name)).ne(project.sheets.iter().map(|s| (s.sheet_id, &s.sheet_name)))
        });
        if topology_changed || presentation_changed {
            project.named_graph = Arc::default();
        }
        // Named anchors can attach to moving geometry and join other sheets. A reference-only
        // board edit changes no electrical input — the sheets, components, nets and classes
        // allocations are shared and the graphs stay valid — so it keeps them (and a completed
        // pour's cache key) instead of cloning the sheet list.
        let reference_only_board = source.is_some_and(|old| {
            !Self::board_changed_beyond_reference_intent(&old.board, &project.board)
                && Arc::ptr_eq(&old.components, &project.components)
                && Arc::ptr_eq(&old.parameters, &project.parameters)
                && old.name == project.name
                && Arc::ptr_eq(&old.sheets, &project.sheets)
                && Arc::ptr_eq(&old.net_registry, &project.net_registry)
                && Arc::ptr_eq(&old.net_classes, &project.net_classes)
        });
        if !reference_only_board && (presentation_changed || project.requires_project_graph() || source.is_some_and(Project::requires_project_graph))
        {
            project.named_graph = Arc::default();
            for sheet in Arc::make_mut(&mut project.sheets) {
                #[cfg(test)]
                annotation::tests::count_work(|work| work.invalidated_sheets += 1);
                sheet.connectivity = Arc::default();
            }
        }
    }

    /// Stage 1 has no placement outputs. Reconcile native state, finalize reference rows, and
    /// check the exact candidate before any edit or approval can publish it.
    fn prepare_with(&self, project: Project, input: &board::relations::RelationInput) -> Result<board::relations::Prepared, CommandError> {
        self.prepare_with_reconcile(project, input, Project::reconcile_nets)
    }

    /// Share full edit preparation while allowing callers that run `encode_documents`
    /// themselves to avoid encoding the board document twice.
    pub(crate) fn prepare_with_board_check(
        &self,
        project: Project,
        input: &board::relations::RelationInput,
        check_board_size: bool,
    ) -> Result<board::relations::Prepared, CommandError> {
        self.prepare_with_source(self.project.as_ref(), project, input, check_board_size, Project::reconcile_nets)
    }

    /// Variant of [`Self::prepare_with`] that runs a caller-supplied net reconciliation step
    /// (for example carrying relocated label anchors across a sheet merge).
    fn prepare_with_reconcile(
        &self,
        project: Project,
        input: &board::relations::RelationInput,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
    ) -> Result<board::relations::Prepared, CommandError> {
        self.prepare_with_source(self.project.as_ref(), project, input, true, reconcile)
    }

    /// Prepare `project` against an explicit predecessor `source`, with an optional board size
    /// check. A whole-project replacement passes `None` so the replaced project's lock guards
    /// and relations do not constrain the fresh candidate; size checks still compare with the
    /// open project.
    fn prepare_with_source(
        &self,
        source: Option<&Arc<Project>>,
        project: Project,
        input: &board::relations::RelationInput,
        check_board_size: bool,
        reconcile: impl FnOnce(&mut Project, Option<&Project>) -> Result<(), CommandError>,
    ) -> Result<board::relations::Prepared, CommandError> {
        use board::relations::{self, RelationStage};
        #[cfg(test)]
        relations::probes::hit(relations::probes::Op::Prepare(self.relation_stage));
        let (mut project, highest) =
            phase_timing::timed("core", || Self::prepare_core_from_snapshot(source, self.defer_net_reconciliation, project, reconcile))?;
        self.embed_new_model_pins(&mut project);
        // Drop unused pins before certification. Ordinary edits (notably paste) never
        // acquire provenance from coincidental matches in the destination catalog.
        self.libraries.pin_git(self.project.as_deref(), &mut project, false).map_err(CommandError::InvalidParams)?;
        let previous = source.map(Arc::as_ref).filter(|p| p.same_document(&project));
        let outer = self.relation_stage == RelationStage::Outer;
        let had_relations = previous.is_some_and(|p| p.board.relations.is_some());
        let disclosure = if outer {
            phase_timing::timed("relations", || Self::finalize_relations(previous, &mut project, (self.revision + 1).max(highest), input))?
        } else {
            relations::Disclosure::default()
        };
        let check_size = |project: &Project| {
            if check_board_size {
                Self::check_snapshot_size(self.project.as_deref(), project, outer)
            } else {
                board::zones::validate(project).map_err(CommandError::InvalidParams)?;
                board::teardrop::validate(project).map_err(CommandError::InvalidParams)
            }
        };
        let certify = input.review || disclosure.affected;
        let native = !outer || (!had_relations && project.board.relations.is_none());
        if native && !certify {
            // Preserve the native pre-watermark guard order for ordinary never-opted-in edits.
            phase_timing::timed("size_check", || check_size(&project))?;
        }
        let project = phase_timing::timed("watermark", || self.retain_allocation_watermark(Arc::new(project)));
        let digest = if certify {
            Some(phase_timing::timed("certify", || relations::certify(project.clone()))?)
        } else {
            if !native {
                phase_timing::timed("size_check", || check_size(&project))?;
            }
            if Self::needs_directives_size_check(self.project.as_deref(), &project) {
                phase_timing::timed("directives_size_check", || {
                    persistence::check_documents_size(project.clone()).map_err(CommandError::InvalidParams)
                })?;
            }
            None
        };
        Ok(relations::Prepared { snapshot: project, highest, digest, disclosure })
    }

    /// The teardrop guard rejects all other board changes, because it cannot revalidate
    /// existing teardrop geometry. Reference intent, the dimension follow setting, the removal
    /// limit, DRC waivers and parallel run limits do not affect physical copper, so compare the
    /// complete candidate with only those fields temporarily restored to their old values. Saving
    /// a first limit also writes board defaults; they count as unchanged while they equal the
    /// built-in ones.
    /// The comparison runs on a private copy and never disturbs the shared board.
    fn board_changed_beyond_reference_intent(before: &Arc<board::Board>, after: &Arc<board::Board>) -> bool {
        if Arc::ptr_eq(before, after) {
            return false;
        }
        if before.reference_intent == after.reference_intent
            && before.dimension_follow == after.dimension_follow
            && before.removal_limit == after.removal_limit
            && before.rules == after.rules
            && before.waivers == after.waivers
        {
            return before != after;
        }
        let mut candidate = (**after).clone();
        candidate.reference_intent = before.reference_intent.clone();
        candidate.dimension_follow = before.dimension_follow;
        candidate.removal_limit = before.removal_limit;
        candidate.waivers = Arc::clone(&before.waivers);
        let copper = |rules: &Option<board::rules::Settings>| {
            let rules = rules.as_ref();
            (
                rules.map(|rules| rules.values).unwrap_or_default(),
                rules.and_then(|rules| rules.hole_spacing),
                rules.and_then(|rules| rules.solder_mask),
            )
        };
        if copper(&before.rules) == copper(&after.rules) {
            candidate.rules = before.rules.clone();
        }
        before.as_ref() != &candidate
    }

    /// Whether an edit changes anything on the board that stored teardrops could depend on. They
    /// are shaped within the Board Outline and around copper, so drawings on other layers are
    /// left out of the comparison along with reference intent.
    fn teardrop_surroundings_changed(before: &Project, after: &Project) -> bool {
        if !Self::board_changed_beyond_reference_intent(&before.board, &after.board) {
            return false;
        }
        let outlines = |project: &Project| project.boards().map(|view| view.authored_outline()).collect::<Vec<_>>();
        if outlines(before) != outlines(after) {
            return true;
        }
        let mut candidate = (*after.board).clone();
        candidate.drawings = before.board.drawings.clone();
        candidate.outline = before.board.outline;
        Self::board_changed_beyond_reference_intent(&before.board, &Arc::new(candidate))
    }

    /// Only edits that actually resolved definitions from this catalog may acquire pins.
    fn change_from_catalog(&mut self, mut project: Project) -> Result<(), CommandError> {
        self.libraries.pin_git(self.project.as_deref(), &mut project, true).map_err(CommandError::InvalidParams)?;
        self.change(project)
    }

    /// A preview's private session captures one prepared candidate; ordinary callers publish
    /// without acquiring or accepting approval.
    fn change(&mut self, project: Project) -> Result<(), CommandError> {
        self.change_with_native_poses(project, [])
    }

    /// Prepare a candidate with caller-supplied anchor relocations without publishing it.
    /// Runs the same net reconciliation, relation finalization, snapshot size check, and
    /// disclosure decision check that [`Self::change_with_relocated_anchors`] runs on Apply.
    pub(crate) fn prepare_change_with_relocated_anchors(
        &self,
        project: Project,
        relocated: &BTreeMap<nets::Anchor, nets::Anchor>,
    ) -> Result<board::relations::Prepared, CommandError> {
        let prepared = if relocated.is_empty() {
            self.prepare_with(project, &board::relations::RelationInput::default())?
        } else {
            let reconcile = |candidate: &mut Project, before: Option<&Project>| candidate.reconcile_nets_with_anchors(before, relocated);
            self.prepare_with_reconcile(project, &board::relations::RelationInput::default(), reconcile)?
        };
        prepared.disclosure.require_no_decisions()?;
        Ok(prepared)
    }

    /// Publish or capture a candidate while carrying caller-supplied old-to-new anchor
    /// relocations into net reconciliation. Inside a deferred sheet transaction, stash the
    /// relocations so `apply_to_sheet` applies them when reconciling against the canonical project.
    pub(crate) fn change_with_relocated_anchors(
        &mut self,
        project: Project,
        relocated: BTreeMap<nets::Anchor, nets::Anchor>,
    ) -> Result<(), CommandError> {
        if self.defer_net_reconciliation {
            self.change(project)?;
            self.relocated_net_anchors = relocated;
            return Ok(());
        }
        if let Some((input, prior)) = self.relation_capture.take() {
            if prior.is_some() {
                return Err(CommandError::InvalidParams("preview intent attempted more than one publication".into()));
            }
            let prepared = if relocated.is_empty() {
                self.prepare_with(project, &input)?
            } else {
                let reconcile = |candidate: &mut Project, before: Option<&Project>| candidate.reconcile_nets_with_anchors(before, &relocated);
                self.prepare_with_reconcile(project, &input, reconcile)?
            };
            self.relation_capture = Some((input, Some(prepared)));
        } else {
            let prepared = self.prepare_change_with_relocated_anchors(project, &relocated)?;
            self.publish(prepared);
        }
        Ok(())
    }

    /// Shared publication and preview capture. Carry validated native pose selections (including
    /// unchanged align anchors) to review only. Direct and Raw commands retain the ordinary
    /// preparation path.
    fn change_with_native_poses(&mut self, project: Project, poses: impl IntoIterator<Item = u64>) -> Result<(), CommandError> {
        if let Some((mut input, prior)) = self.relation_capture.take() {
            if prior.is_some() {
                return Err(CommandError::InvalidParams("preview intent attempted more than one publication".into()));
            }
            input.explicit_poses.extend(poses);
            let prepared = self.prepare_with(project, &input)?;
            self.relation_capture = Some((input, Some(prepared)));
        } else {
            let prepared = phase_timing::timed("prepare", || self.prepare_with(project, &board::relations::RelationInput::default()))?;
            prepared.disclosure.require_no_decisions()?;
            phase_timing::timed("publish", || self.publish(prepared));
        }
        Ok(())
    }

    /// Publish `project` as a replacement of the open project, prepared without the open project
    /// as its editing predecessor. Re-importing identical source regenerates the same project
    /// and record IDs, which `change` would reject against locked items of the replaced
    /// project. The open snapshot stays in history for Undo, and a failure changes nothing.
    fn change_replacing(&mut self, project: Project) -> Result<(), CommandError> {
        if self.relation_capture.is_some() {
            return self.change(project);
        }
        let prepared = self.prepare_with_source(None, project, &board::relations::RelationInput::default(), true, Project::reconcile_nets)?;
        prepared.disclosure.require_no_decisions()?;
        self.publish(prepared);
        Ok(())
    }

    /// Publish an already validated candidate. Metadata-only handlers use the same history
    /// boundary after verifying their own payload; only topology edits prepare connectivity.
    fn publish_prepared_change(&mut self, project: Project, highest: u64) {
        self.adopt_change(Arc::new(project), highest);
    }

    /// Publish an already validated candidate. The caller must still hold its exact source.
    /// New edits clear redo and advance the revision past the highest ID allocated in the edit.
    fn adopt_change(&mut self, project: Arc<Project>, highest: u64) {
        let project = self.retain_allocation_watermark(project);
        self.publish_change(project, highest);
    }

    /// Adopt the exact checked candidate once, without deriving or mutating authored fields again.
    fn publish(&mut self, prepared: board::relations::Prepared) {
        let published: Result<(), std::convert::Infallible> = self.publish_checked(prepared, |_| Ok(()));
        match published {
            Ok(()) => {}
            Err(never) => match never {},
        }
    }

    /// Publish a prepared candidate as [`Self::publish_change_checked`] does: a refusal from
    /// `check` restores the session exactly.
    fn publish_checked<E>(&mut self, prepared: board::relations::Prepared, check: impl FnOnce(&Self) -> Result<(), E>) -> Result<(), E> {
        #[cfg(test)]
        board::relations::probes::hit(board::relations::probes::Op::Publish(self.relation_stage));
        let board::relations::Prepared { snapshot: project, highest, .. } = prepared;
        self.publish_change_checked(project, highest, check)
    }

    /// Adopt a validated snapshot whose allocation watermark has already been retained.
    fn publish_validated_snapshot(&mut self, project: Arc<Project>, highest: u64) {
        self.publish_change(project, highest);
    }

    /// Publish an already validated candidate through shared Undo/Redo and revision handling.
    /// Deferred callers must recheck snapshot authority; callers skipping prepare_change must
    /// preserve topology, identities and allocation metadata.
    fn publish_change(&mut self, project: Arc<Project>, highest: u64) {
        let published: Result<(), std::convert::Infallible> = self.publish_change_checked(project, highest, |_| Ok(()));
        match published {
            Ok(()) => {}
            Err(never) => match never {},
        }
    }

    /// Publish as [`Self::publish_change`] does, but first show `check` the session in its
    /// published state (project, revision, Undo/Redo availability, cleared previews). If `check`
    /// refuses, the project, revision, Undo and Redo stacks and cached previews are restored and
    /// its error is returned. `check` must not mutate the session; it receives `&Self`.
    fn publish_change_checked<E>(&mut self, project: Arc<Project>, highest: u64, check: impl FnOnce(&Self) -> Result<(), E>) -> Result<(), E> {
        let update_plan = self.update_plan.take();
        let setup_preview = self.setup_preview.take();
        let inspection_summary_cache = self.inspection_summary_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let redo = std::mem::take(&mut self.redo);
        let revision = self.revision;
        let previous_replaced = self.project_replaced;
        let previous = self.project.replace(project);
        let retained = retained_membership_bytes(previous.as_deref(), self.project.as_deref());
        self.undo.push(HistoryEntry::Project(previous, retained, previous_replaced));
        self.revision = (revision + 1).max(highest);
        if let Err(error) = check(self) {
            if let Some(HistoryEntry::Project(previous, _, replaced)) = self.undo.pop() {
                self.project = previous;
                self.project_replaced = replaced;
            }
            self.revision = revision;
            self.redo = redo;
            self.update_plan = update_plan;
            self.setup_preview = setup_preview;
            *self.inspection_summary_cache.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = inspection_summary_cache;
            return Err(error);
        }
        let refused = std::mem::take(&mut *self.model_refusals.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let previous = match self.undo.last() {
            Some(HistoryEntry::Project(previous, _, _)) => previous.as_deref(),
            _ => None,
        };
        let notices = part_instances::model_storage::notices(previous, self.project.as_deref(), &refused);
        self.model_notices = (self.revision, notices);
        self.trim_history();
        Ok(())
    }

    /// Order a successful host preference edit with the session's authored edits. The host must
    /// record only effective changes. Recording an edit discards redo and leaves the authored
    /// snapshot, revision, recovery journal and file dirty state alone.
    pub fn record_local_edit(&mut self, edit: impl std::any::Any + Send + Sync) {
        self.new_history_entry(HistoryEntry::Local(Arc::new(edit)));
    }

    /// Read the local action from the last Undo or Redo. Hosts apply it before dispatching another
    /// history command. Ordinary project changes and fresh sessions have no local action.
    pub fn take_local_history_step(&mut self) -> Option<edits::LocalHistoryStep> {
        self.local_history_step.take()
    }

    /// Both kinds of new edits share the history bound and clear the same redo stack.
    fn new_history_entry(&mut self, entry: HistoryEntry) {
        self.undo.push(entry);
        self.trim_history();
        self.redo.clear();
    }

    /// Drop the oldest Undo entries while more than [`MAX_HISTORY`] remain or the membership
    /// bytes that only history keeps exceed [`MAX_HISTORY_MEMBERSHIP_BYTES`]. The newest entry
    /// always stays, so the edit just made can be undone. Undo and Redo only move existing
    /// snapshots and never add retained bytes, so only new entries need this.
    fn trim_history(&mut self) {
        let budget = history_membership_budget();
        let mut retained = self.undo.iter().map(HistoryEntry::retained_bytes).fold(0usize, usize::saturating_add);
        let mut dropped = 0;
        while self.undo.len() - dropped > 1 && (self.undo.len() - dropped > MAX_HISTORY || retained > budget) {
            retained -= self.undo[dropped].retained_bytes();
            dropped += 1;
        }
        self.undo.drain(..dropped);
    }

    /// Recount what each Undo and Redo snapshot retains after snapshots were replaced in place.
    fn recount_history_bytes(&mut self) {
        for stack in [&mut self.undo, &mut self.redo] {
            let mut next = self.project.clone();
            for entry in stack.iter_mut().rev() {
                if let HistoryEntry::Project(project, retained, _) = entry {
                    *retained = retained_membership_bytes(project.as_deref(), next.as_deref());
                    next = project.clone();
                }
            }
        }
    }

    /// Move through authored snapshots and local changes in order. Only authored changes advance
    /// revision and adopt allocation and profile watermarks from the snapshot being left.
    fn step(&mut self, forward: bool) {
        self.local_history_step = None;
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        match from.pop() {
            Some(HistoryEntry::Local(edit)) => {
                self.local_history_step = Some(edits::LocalHistoryStep { edit: edit.clone(), forward });
                to.push(HistoryEntry::Local(edit));
            }
            Some(HistoryEntry::Project(state, _, replaced)) => {
                self.update_plan = None;
                self.setup_preview = None;
                self.inspection_summary_cache = std::sync::Mutex::new(None);
                let prior_replaced = self.project_replaced;
                let prior = std::mem::replace(&mut self.project, state);
                self.project_replaced = replaced;
                if let (Some(project), Some(previous)) = (&self.project, &prior)
                    && previous.same_document(project)
                {
                    let project = Project::with_allocation_watermark(project.clone(), previous.numeric_id_high_water);
                    self.project = Some(Project::with_assembly_profile_watermarks(project, previous));
                }
                let retained = retained_membership_bytes(prior.as_deref(), self.project.as_deref());
                to.push(HistoryEntry::Project(prior, retained, prior_replaced));
                self.revision += 1;
            }
            None => {}
        }
    }

    /// Preserve allocation metadata when adopting an earlier snapshot of the current project.
    /// Opening a different project starts that project's independent saved allocation lineage.
    fn retain_allocation_watermark(&self, project: Arc<Project>) -> Arc<Project> {
        let previous = self.project.as_ref().filter(|old| old.same_document(&project)).and_then(|old| old.numeric_id_high_water);
        Project::with_allocation_watermark(project, previous)
    }
}

/// Whether this call is an edit's dry run, answered with the proposed native document changes
/// instead of a new revision: symbol fields, net labels, sheet drawings, buses and bus entries
/// with `dry_run: true`.
pub fn is_document_preview(id: &str, params: &Value) -> bool {
    matches!(
        id,
        SET_SYMBOL_FIELDS
            | net_labels::ADD
            | net_labels::SET
            | net_labels::DELETE
            | sheet_graphics::ADD
            | sheet_graphics::SET
            | sheet_graphics::DELETE
            | buses::DRAW
            | buses::SET
            | buses::DELETE
            | buses::PLACE_ENTRY
            | buses::SET_ENTRY
            | buses::DELETE_ENTRY
    ) && params["dry_run"].as_bool() == Some(true)
}

/// Whether a command's reply names the objects it created: `pcb.add_tracks`, `pcb.add_via`,
/// `pcb.add_zone`, `pcb.add_drawing` and the commands that split, merge, cut and copy zones.
fn returns_created_ids(id: &str) -> bool {
    matches!(id, ADD_TRACKS | ADD_VIA | board::zones::ADD_ZONE | ADD_DRAWING) || board::zones::reshape::handles(id)
}

/// Whether a command creates footprint placements and answers with their `courtyard_overlaps`.
fn places_footprints(id: &str) -> bool {
    matches!(id, PLACE_FOOTPRINT | PLACE_ASSIGNED_FOOTPRINT | PLACE_ASSIGNED_FOOTPRINTS)
}

/// Whether `id` with `params` is a footprint move whose result names the tracks it drags:
/// `pcb.set_footprint_transform`, `pcb.place_near_pad`, `pcb.arrange_on_circle`, `pcb.swap_footprints`, `pcb.copy_block_layout`, and `pcb.align_footprints` except set-pitch distribution,
/// which runs through the prepared copper path and answers like other copper edits.
pub fn reports_dragged_tracks(id: &str, params: &Value) -> bool {
    matches!(id, SET_FOOTPRINT_TRANSFORM | PLACE_NEAR_PAD | ARRANGE_ON_CIRCLE | SWAP_FOOTPRINTS | COPY_BLOCK_LAYOUT)
        || (id == ALIGN_FOOTPRINTS && !board::track::preparation::can_prepare_copper_edit(id, params))
}

/// Generate a persistent document or board-record ID and report unavailable system entropy.
/// Inside an [`id_entropy::SeededScope`] (a KiCad import) the ID is reproducible instead.
fn fresh_id() -> Result<uuid::Uuid, CommandError> {
    let mut bytes = [0; 16];
    id_entropy::fill(&mut bytes).map_err(|error| CommandError::Unavailable(format!("could not create a project identity: {error}")))?;
    Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
}

/// Compare restored authored content while allowing monotonic allocation metadata to advance.
/// Failure/no-op tests should continue comparing exact pointers instead.
#[cfg(test)]
fn assert_same_content(expected: &Arc<Project>, actual: &Arc<Project>) {
    assert!(actual.numeric_id_high_water.unwrap_or(0) >= expected.numeric_id_high_water.unwrap_or(0));
    let expected = Project::with_allocation_watermark(expected.clone(), actual.numeric_id_high_water);
    let expected = Project::with_assembly_profile_watermarks(expected, actual);
    assert_eq!(persistence::encode_documents(expected).unwrap(), persistence::encode_documents(actual.clone()).unwrap());
}

/// Assignment previews use the ordinary edit commands and never publish a candidate.
fn is_assignment_preview(id: &str, params: &Value) -> bool {
    matches!(id, nets::SET_CLASSES | nets::SET_CLASSES_BULK | part_groups::SET_GROUPS | part_groups::SET_GROUPS_BULK)
        && params["dry_run"].as_bool() == Some(true)
}

/// Validate declared inputs, requiring mandatory parameters and rejecting unknown or invalid values.
/// Remap rows keep the decoder's shape or value reason, not necessarily an individual key path,
/// and annotation options keep their parser's diagnostic.
/// The native item envelope is decoded separately after this outer check.
fn check_params(command: &Command, params: &Value) -> Result<(), CommandError> {
    let empty = Map::new();
    let given = check_param_object(command, params, &empty)?;
    for param in command.params {
        if let Some(value) = declared_value(command, param, given)? {
            check_param_value(command, param, value)?;
        }
    }
    if command.id == EXPORT_FABRICATION && given.get("recipe").is_some() && given.get("neutral_net_names").and_then(Value::as_bool) == Some(true) {
        return Err(CommandError::InvalidParams("neutral_net_names is not supported when running a saved output recipe".into()));
    }
    Ok(())
}

fn check_param_object<'a>(command: &Command, params: &'a Value, empty: &'a Map<String, Value>) -> Result<&'a Map<String, Value>, CommandError> {
    let given = match params {
        Value::Null => empty,
        Value::Object(o) => o,
        _ => return Err(CommandError::InvalidParams(format!("`{}` takes an object of parameters", command.id))),
    };
    if let Some(extra) =
        given.keys().find(|k| !command.params.iter().any(|p| p.name == k.as_str()) && !(k.as_str() == "sheet" && sheets::scoped_command(command.id)))
    {
        return Err(CommandError::InvalidParams(format!("`{}` has no parameter `{extra}`", command.id)));
    }
    if let Some(sheet) = given.get("sheet") {
        sheets::SHEET.kind.validate(sheet).map_err(|message| CommandError::InvalidParams(message.to_owned()))?;
    }
    Ok(given)
}

fn declared_value<'a>(command: &Command, param: &Param, given: &'a Map<String, Value>) -> Result<Option<&'a Value>, CommandError> {
    let value = given.get(param.name);
    if param.required && value.is_none() {
        return Err(CommandError::InvalidParams(format!("`{}` needs `{}`", command.id, param.name)));
    }
    Ok(value)
}

/// Check one given parameter before its command runs.
///
/// # Errors
/// Returns `InvalidParams`, normally starting with the parameter's name. Kinds with their own
/// checker, such as pad properties, keep its detailed reason; the others give the fixed text of
/// [`ParamKind::validate`].
fn check_param_value(command: &Command, param: &Param, value: &Value) -> Result<(), CommandError> {
    if let (ParamKind::TrackPath, Some(points)) = (param.kind, value.as_array()) {
        board::track::validate_path_point_count(points.len()).map_err(CommandError::InvalidParams)?;
    }
    if let Some(message) = param.kind.footprint_size_error(value) {
        return Err(CommandError::InvalidParams(format!("`{}` {message}", param.name)));
    }
    let checked = if command.id == library::sources::PREVIEW_PIN_REMAP && param.name == "item" {
        value.is_object().then_some(()).ok_or_else(|| "Pin remap item must be an object.".into())
    } else if command.id == library::sources::CHECK_LAND_PATTERN_DEVIATION && param.name == "definition_revision" {
        board::assembly_profile::integer(value)
            .filter(|n| (1..=i64::from(u32::MAX)).contains(n))
            .map(|_| ())
            .ok_or_else(|| "must be a positive 32-bit revision".to_owned())
    } else if matches!(param.kind, ParamKind::PlacedPadProperties) {
        board::padstack::check_properties(value)
    } else if matches!(param.kind, ParamKind::PinRemaps) {
        authoring::remap::decode(value).map(|_| ())
    } else if matches!(param.kind, ParamKind::LandPatternInput) {
        board::land_pattern::deviation::validate_input_value(value).map(|_| ())
    } else if matches!(param.kind, ParamKind::LandPatternFootprint) {
        board::land_pattern::generate::validate_request_value(value).map(|_| ())
    } else if matches!(param.kind, ParamKind::LandPatternPreset) {
        board::land_pattern::presets::validate_request_value(value).map(|_| ())
    } else if matches!(param.kind, ParamKind::AnnotationOptions) {
        annotation::options::parse(value).map(|_| ())
    } else if matches!(param.kind, ParamKind::FootprintRevisionUpdates) {
        // A refusal of one update already reads `Update N (part-instance): ...`; report it as
        // it is, without the parameter name. A refusal of the whole list keeps the name.
        match library::sources::validate_footprint_revision_updates(value) {
            Err(library::sources::FootprintRevisionUpdatesRefusal::Update(message)) => return Err(CommandError::InvalidParams(message)),
            Err(library::sources::FootprintRevisionUpdatesRefusal::List(message)) => Err(message.to_owned()),
            Ok(()) => Ok(()),
        }
    } else if matches!(param.kind, ParamKind::AuthoringItem) {
        // Say why the item does not decode, as saving the same item does (#1955).
        param.kind.validate(value).map_err(|shape| {
            serde_json::to_vec(value)
                .ok()
                .and_then(|bytes| authoring::Item::decode(&bytes).err())
                .map_or_else(|| shape.to_owned(), |reason| format!("{shape}: {reason}"))
        })
    } else if matches!(param.kind, ParamKind::PartMetadata) {
        // Name the broken field rule rather than only saying the metadata is invalid.
        param.kind.validate(value).map_err(|shape| {
            serde_json::from_value::<schematic::fields::Metadata>(value.clone())
                .ok()
                .and_then(|metadata| metadata.validate().err())
                .unwrap_or_else(|| shape.to_owned())
        })
    } else {
        param.kind.validate(value).map_err(str::to_owned)
    };
    checked.map_err(|message| {
        // Match the side prefix used by diff_rule_sets when a document fails decoding.
        if command.id == rule_set::DIFF && matches!(param.kind, ParamKind::RuleSet) {
            CommandError::InvalidParams(format!("{}: {message}", param.name))
        } else {
            CommandError::InvalidParams(format!("`{}` {message}", param.name))
        }
    })
}

fn name_param(params: &Value) -> Result<String, CommandError> {
    let name = params["name"].as_str().unwrap_or_default().trim();
    if name.is_empty() {
        return Err(CommandError::InvalidParams("the name can't be empty".to_owned()));
    }
    if name.chars().count() > MAX_NAME {
        return Err(CommandError::InvalidParams(format!("the name can't be longer than {MAX_NAME} characters")));
    }
    if name.chars().any(char::is_control) {
        return Err(CommandError::InvalidParams("the name can't contain control characters".to_owned()));
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(session: &Session) -> Option<&str> {
        session.project().map(|p| p.name.as_str())
    }

    #[test]
    fn undo_and_redo_walk_the_history_and_the_revision_never_repeats() {
        let mut s = Session::default();
        s.execute("project.new", &json!({"name": "a"})).unwrap();
        s.execute("project.rename", &json!({"name": "b"})).unwrap();
        s.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(name(&s), Some("a"));
        s.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(name(&s), None);
        s.execute("edit.redo", &Value::Null).unwrap();
        assert_eq!(name(&s), Some("a"));
        assert_eq!(s.revision(), 5);
    }

    /// An inspector can change fields and orientation in one history step. Invalid input or a
    /// stale revision cannot partially change either, and older callers retain orientation.
    #[test]
    fn property_fields_and_orientation_are_one_atomic_edit() {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":1})).unwrap();
        let before = s.snapshot().unwrap();
        let mut params = json!({"symbol":"symbol-2","reference":"R7","value":"4.7k","rotation":90,"expected_revision":s.revision()});
        let revision = s.revision();
        s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
        assert_eq!(s.revision(), revision + 1);
        let changed = s.snapshot().unwrap();
        assert_eq!(changed.symbols()[0].turns(), 1);
        assert_eq!(changed.reference(&changed.symbols()[0]), "R7");
        params["expected_revision"] = json!(s.revision());
        s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
        assert_eq!(s.revision(), revision + 1);
        params["rotation"] = json!(45);
        params["value"] = json!("invalid turn");
        assert!(s.apply(SET_SYMBOL_FIELDS, &params).is_err());
        assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
        params["rotation"] = json!(180);
        params["expected_revision"] = json!(revision);
        assert!(s.apply(SET_SYMBOL_FIELDS, &params).is_err());
        assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }

    /// Property position edits use the same wire contacts/healing as movement while committing
    /// fields and rotation once. Invalid coordinates and stale revisions preserve all history.
    #[test]
    fn property_position_edits_are_atomic_and_preserve_wires() {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        for x_nm in [0, 25_400_000] {
            s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        }
        s.apply(
            CONNECT_PINS,
            &json!({"from":{"symbol":"symbol-2","terminal":"2"},"to":{"symbol":"symbol-3","terminal":"1"},"expected_revision":s.revision()}),
        )
        .unwrap();
        let before = s.snapshot().unwrap();
        let revision = s.revision();
        let mut params = json!({"symbol":"symbol-2","reference":"R7","value":"4.7k","rotation":90,
            "x_nm":2_540_001,"y_nm":-1_270_001,"expected_revision":revision});
        s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
        assert_eq!(s.revision(), revision + 1);
        let changed = s.snapshot().unwrap();
        assert_eq!(changed.symbols()[0].position, Point { x_nm: 2_540_001, y_nm: -1_270_001 });
        assert_eq!(changed.symbols()[0].turns(), 1);
        assert_eq!(changed.reference(&changed.symbols()[0]), "R7");
        assert!(!before.same_connectivity(&changed));
        let documents = persistence::encode_documents(changed.clone()).unwrap();
        assert_eq!(persistence::encode_documents(persistence::decode_documents(&documents).unwrap()).unwrap(), documents);
        let inspected = s.inspect();
        for (key, value) in [("x_nm", json!(MAX_CENTER_NM + 1)), ("y_nm", json!("1 mm")), ("x_nm", Value::Null)] {
            let mut invalid = params.clone();
            invalid["expected_revision"] = json!(s.revision());
            invalid["value"] = json!("must not apply");
            invalid[key] = value;
            assert!(s.apply(SET_SYMBOL_FIELDS, &invalid).is_err());
            assert_eq!(s.inspect(), inspected);
        }
        assert!(s.apply(SET_SYMBOL_FIELDS, &params).is_err(), "stale revision");
        params["expected_revision"] = json!(s.revision());
        params.as_object_mut().unwrap().remove("y_nm");
        s.apply(SET_SYMBOL_FIELDS, &params).unwrap();
        assert_eq!(s.inspect(), inspected, "omitted axes retain exact positions and an unchanged edit is a no-op");
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        s.apply("edit.redo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
    }

    /// `reference` and `value` are each optional: an omitted one keeps its text, each edit is one
    /// revision-checked undo step, and a request naming no edit is refused without any change.
    #[test]
    fn symbol_fields_change_value_or_reference_alone() {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        for x_nm in [0, 25_400_000] {
            s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        }
        let fields = |s: &Session| {
            let project = s.project().unwrap();
            (project.reference(&project.symbols()[0]), project.value(&project.symbols()[0]).to_owned())
        };
        let (reference, value) = fields(&s);
        assert_ne!(value, "4.7k");

        let before = s.snapshot().unwrap();
        let revision = s.revision();
        s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","value":" 4.7k ","expected_revision":revision})).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(fields(&s), (reference.clone(), "4.7k".to_owned()), "value alone keeps the reference");
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "one undo step");

        let revision = s.revision();
        s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R7","expected_revision":revision})).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(fields(&s), ("R7".to_owned(), value.clone()), "reference alone keeps the value");
        let taken = s.project().unwrap().reference(&s.project().unwrap().symbols()[1]);
        let changed = s.snapshot().unwrap();
        for invalid in [json!({"reference":taken}), json!({"reference":"R 9"}), json!({"value":" "})] {
            let mut params = json!({"symbol":"symbol-2","expected_revision":s.revision()});
            params.as_object_mut().unwrap().extend(invalid.as_object().unwrap().clone());
            assert!(matches!(s.apply(SET_SYMBOL_FIELDS, &params), Err(CommandError::InvalidParams(_))), "{params}");
            assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
        }
        assert!(
            matches!(
                s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","value":"stale","expected_revision":revision})),
                Err(CommandError::StaleRevision { .. })
            ),
            "a stale value-only edit is refused"
        );
        assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));

        let revision = s.revision();
        for neither in [
            json!({"symbol":"symbol-2","expected_revision":revision}),
            json!({"symbol":"symbol-2","dry_run":false,"auto_heal":true,"expected_revision":revision}),
        ] {
            let Err(CommandError::InvalidParams(message)) = s.apply(SET_SYMBOL_FIELDS, &neither) else {
                panic!("a request naming no edit must be refused: {neither}");
            };
            assert!(message.contains("at least one of `reference`, `value`"), "{message}");
            assert_eq!(s.revision(), revision);
            assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
        }

        s.apply(SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R8","value":"10k","expected_revision":revision})).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(fields(&s), ("R8".to_owned(), "10k".to_owned()), "both together keep their behaviour");
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&changed, &s.snapshot().unwrap()));
    }

    /// A coordinate edit that would drop a pin on an ambiguous wire crossing rejects its field
    /// changes too, whether automatic wire cleanup is enabled or disabled.
    #[test]
    fn ambiguous_property_moves_reject_the_whole_draft() {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        let g = schematic::GRID_NM;
        for (from, to) in [
            (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 20 * g, y_nm: 0 }),
            (Point { x_nm: 10 * g, y_nm: -10 * g }, Point { x_nm: 10 * g, y_nm: 10 * g }),
        ] {
            s.apply(DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":s.revision()})).unwrap();
        }
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":40*g,"y_nm":40*g,"expected_revision":s.revision()})).unwrap();
        let before = s.inspect();
        let symbol = s.project().unwrap().symbols()[0].id();
        for auto_heal in [true, false] {
            assert!(
                s.apply(
                    SET_SYMBOL_FIELDS,
                    &json!({"symbol":symbol,"reference":"R7","value":"not applied",
                "x_nm":14*g,"y_nm":0,"auto_heal":auto_heal,"expected_revision":s.revision()})
                )
                .is_err()
            );
            assert_eq!(s.inspect(), before);
        }
    }

    /// Rotating turns the pins and the wire follows; deleting removes the symbol with its wires
    /// and footprint as one undo step; field edits are checked and clear back to the defaults.
    #[test]
    fn rotate_delete_and_edit_fields_go_through_the_command_set() {
        let mut s = Session::default();
        s.apply("project.new", &json!({"name": "Edits"})).unwrap();
        for x_nm in [0, 25_400_000] {
            s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": x_nm, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        }
        let link = json!({"from": {"symbol": "symbol-2", "terminal": "2"}, "to": {"symbol": "symbol-3", "terminal": "1"}, "expected_revision": s.revision()});
        s.apply(CONNECT_PINS, &link).unwrap();
        s.apply(ROTATE_SYMBOL, &json!({"symbol": "symbol-2", "expected_revision": s.revision()})).unwrap();
        let symbol = &s.inspect()["project"]["schematic"]["symbols"][0];
        assert_eq!(symbol["rotation"], 90);
        // A quarter turn counterclockwise takes pin 2 from the right to the top.
        assert_eq!((symbol["pins"][1]["x_nm"].clone(), symbol["pins"][1]["y_nm"].clone()), (json!(0), json!(-(4 * schematic::GRID_NM))));
        let terminal = s.project().unwrap().wires()[0].terminals()[0];
        assert_eq!(s.project().unwrap().terminal_position(terminal), Some(Point { x_nm: 0, y_nm: -(4 * schematic::GRID_NM) }));

        let fields = |s: &mut Session, reference: &str, value: &str| {
            let params = json!({"symbol": "symbol-3", "reference": reference, "value": value, "expected_revision": s.revision()});
            s.apply(SET_SYMBOL_FIELDS, &params)
        };
        assert!(fields(&mut s, "R1", "1k").is_err(), "R1 is taken");
        assert!(fields(&mut s, "R 9", "1k").is_err(), "no spaces in a reference");
        assert!(fields(&mut s, "R9", " ").is_err(), "a value can't be blank");
        fields(&mut s, " R9 ", "4.7k").unwrap();
        let revision = s.revision();
        fields(&mut s, "R9", "4.7k").unwrap();
        assert_eq!(s.revision(), revision, "an unchanged edit is no step");
        s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 50_800_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        fields(&mut s, "R2", "1k").unwrap();
        let references: Vec<_> =
            s.inspect()["project"]["schematic"]["symbols"].as_array().unwrap().iter().map(|symbol| symbol["reference"].clone()).collect();
        assert_eq!(references, [json!("R1"), json!("R2"), json!("R3")], "a reference back at its default clears the edit");

        let before = s.inspect()["project"].clone();
        s.apply(DELETE_SYMBOL, &json!({"symbol": "symbol-2", "expected_revision": s.revision()})).unwrap();
        let project = s.project().unwrap();
        assert_eq!((project.symbols().len(), project.wires().len()), (2, 0));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.inspect()["project"], before);
    }

    #[test]
    fn a_new_change_clears_redo() {
        let mut s = Session::default();
        s.execute("project.new", &json!({"name": "a"})).unwrap();
        s.execute("edit.undo", &Value::Null).unwrap();
        s.execute("project.new", &json!({"name": "b"})).unwrap();
        assert!(!s.available("edit.redo"));
    }

    #[test]
    fn a_refused_command_changes_nothing() {
        let mut s = Session::default();
        let before = s.inspect();
        for (id, params) in [
            ("no.such", Value::Null),
            ("project.rename", json!({"name": "x"})),
            ("edit.undo", Value::Null),
            ("project.new", json!({"name": "  "})),
            ("project.new", json!({"name": 3})),
            ("project.new", json!({"name": "x", "extra": "y"})),
            ("project.new", json!({"name": "a\nb"})),
            ("project.new", json!({"name": "n".repeat(MAX_NAME + 1)})),
            ("project.new", json!([])),
        ] {
            assert!(s.execute(id, &params).is_err(), "{id} {params}");
            assert_eq!(s.inspect(), before, "{id} {params}");
        }
    }

    /// New Project needs no name: without one the project is Untitled, with its own identity.
    #[test]
    fn a_new_project_without_a_name_is_untitled() {
        let mut s = Session::default();
        s.apply("project.new", &Value::Null).unwrap();
        let first = s.snapshot().unwrap();
        s.apply("project.new", &json!({})).unwrap();
        let second = s.snapshot().unwrap();
        assert_eq!((first.name.as_str(), second.name.as_str()), (UNTITLED, UNTITLED));
        assert!(!first.same_document(&second), "two untitled projects are different documents");
        let schema = command("project.new").unwrap().to_json();
        assert_eq!(schema["params"]["required"], json!([]));
    }

    /// A save that names an untitled project renames its whole history without an undo step or a
    /// new revision. The saved snapshot is swapped in by pointer, and an edit made while the save
    /// ran keeps its changes under the new name. A name the person chose meanwhile is kept.
    #[test]
    fn a_saved_name_renames_the_untitled_history_in_place() {
        let mut s = Session::default();
        s.apply("project.new", &Value::Null).unwrap();
        s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        let original = s.snapshot().unwrap();
        let saved = Arc::new(original.renamed(" blinky ").unwrap());
        assert_eq!(saved.name, "blinky");
        assert!(original.renamed("").is_err() && original.renamed("a\nb").is_err());
        // An edit lands while the save is running.
        s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
        let revision = s.revision();

        assert!(s.adopt_saved_name(&original, &saved));
        assert_eq!(s.revision(), revision);
        assert_eq!((name(&s), s.project().unwrap().symbols().len()), (Some("blinky"), 2));
        assert!(!Arc::ptr_eq(&s.snapshot().unwrap(), &saved), "the later edit is still unsaved");
        s.apply("edit.undo", &Value::Null).unwrap();
        crate::assert_same_content(&saved, &s.snapshot().unwrap());
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(name(&s), Some("blinky"), "undo doesn't bring Untitled back");
        s.apply("edit.redo", &Value::Null).unwrap();
        crate::assert_same_content(&saved, &s.snapshot().unwrap());
        assert!(!s.adopt_saved_name(&original, &saved), "nothing is left to rename");

        // Renamed by the person during the save, the project keeps their name.
        let mut s = Session::default();
        s.apply("project.new", &Value::Null).unwrap();
        let original = s.snapshot().unwrap();
        s.apply("project.rename", &json!({"name": "Mine"})).unwrap();
        s.adopt_saved_name(&original, &Arc::new(original.renamed("file").unwrap()));
        assert_eq!(name(&s), Some("Mine"));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(name(&s), Some("file"));

        // A save of another document renames nothing here.
        let mut other = Session::default();
        other.apply("project.new", &Value::Null).unwrap();
        let foreign = other.snapshot().unwrap();
        assert!(!s.adopt_saved_name(&foreign, &Arc::new(foreign.renamed("x").unwrap())));
        assert!(!s.adopt_saved_name(&original, &Arc::new(foreign.renamed("x").unwrap())), "the copy must be of the same document");

        // A new project started while the first save ran stays Untitled; the saved one, now
        // behind it in undo, takes the name.
        let mut s = Session::default();
        s.apply("project.new", &Value::Null).unwrap();
        let original = s.snapshot().unwrap();
        s.apply("project.new", &Value::Null).unwrap();
        let saved = Arc::new(original.renamed("first").unwrap());
        assert!(s.adopt_saved_name(&original, &saved));
        assert_eq!(name(&s), Some(UNTITLED));
        s.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &saved));
    }

    /// Adopting the same snapshot is a no-op when history already has its saved metadata.
    #[test]
    fn adopting_an_unchanged_saved_snapshot_with_current_history_is_a_noop() {
        let mut s = Session::default();
        s.apply("project.new", &Value::Null).unwrap();
        let prepared = s.snapshot().unwrap().with_board_folders(".").unwrap().with_sheet_occurrences().unwrap();
        s.open_snapshot(Arc::new(prepared));
        s.apply("project.rename", &json!({"name":"Already prepared"})).unwrap();
        let saved = s.snapshot().unwrap();
        let revision = s.revision();
        assert!(!s.adopt_saved_metadata(&saved, &saved));
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&saved, &s.snapshot().unwrap()));
    }

    #[test]
    fn renaming_to_the_same_name_is_not_a_change() {
        let mut s = Session::default();
        s.execute("project.new", &json!({"name": "a"})).unwrap();
        s.execute("project.rename", &json!({"name": " a "})).unwrap();
        assert_eq!(s.revision(), 1);
    }

    #[test]
    fn placing_a_resistor_preserves_position_and_identity_through_history() {
        let mut s = Session::default();
        s.execute("project.new", &json!({"name": "blinky"})).unwrap();
        let place = |revision| json!({"x_nm": 500, "y_nm": -200, "expected_revision": revision});
        let state = s.execute(PLACE_RESISTOR, &place(1)).unwrap();
        let symbol = &state["project"]["schematic"]["symbols"][0];
        assert_ne!(symbol["id"], symbol["component_id"]);
        assert_eq!(symbol["reference"], "R1");
        assert_eq!(symbol["pins"][0], json!({"number": "1", "electrical_type": "passive", "x_nm": 500 - (4 * schematic::GRID_NM), "y_nm": -200}));
        s.execute("project.rename", &json!({"name": "renamed"})).unwrap();
        assert_eq!(&s.inspect()["project"]["schematic"]["symbols"][0], symbol);
        s.execute("edit.undo", &Value::Null).unwrap();
        s.execute("edit.undo", &Value::Null).unwrap();
        assert!(s.project().unwrap().symbols().is_empty());
        s.execute("edit.redo", &Value::Null).unwrap();
        assert_eq!(&s.inspect()["project"]["schematic"]["symbols"][0], symbol);
        s.execute("edit.undo", &Value::Null).unwrap();
        let state = s.execute(PLACE_RESISTOR, &place(s.revision())).unwrap();
        assert_ne!(state["project"]["schematic"]["symbols"][0]["id"], symbol["id"]);
        assert!(!s.available("edit.redo"));
    }

    /// Unit identities come from the parsed library definition, even when the unit is not
    /// named `main`. The placement command and saved unit record preserve that identity.
    #[test]
    fn placement_preserves_the_library_unit_identity() {
        let mut file: Value = serde_json::from_str(include_str!("../../../libraries/basic-components/symbols/resistor.json")).unwrap();
        file["units"][0]["id"] = json!("body");
        let mut definition = library::parse_symbol(&file.to_string()).unwrap();
        definition.library = "unit-identity-fixture".into();
        let definition = Arc::new(definition);
        let mut session = Session::default();
        session.apply("project.new", &json!({"name": "Unit identity"})).unwrap();
        session.place_symbol(definition, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.symbols()[0].unit, "body");
        let sheet_path = format!("sheets/{}.json", snapshot.sheet_target().id());
        let stored = persistence::encode_documents(snapshot).unwrap();
        let sheet: Value = serde_json::from_slice(&stored[&sheet_path]).unwrap();
        assert_eq!(sheet["symbols"][0]["unit"], "body");
        assert_eq!(session.inspect()["project"]["schematic"]["symbols"][0]["unit"], "body");
    }

    /// Number each kind independently and preserve LED terminal identities across undo and redo.
    #[test]
    fn placing_leds_preserves_resistor_references_and_exposes_polarity() {
        let mut s = Session::default();
        s.execute("project.new", &json!({"name": "blinky"})).unwrap();
        for definition in ["resistor", "led", "resistor", "led"] {
            s.execute(
                PLACE_SYMBOL,
                &json!({"definition": definition, "x_nm": 0, "y_nm": 0, "connect_pins": false, "expected_revision": s.revision()}),
            )
            .unwrap();
        }
        let inspected = s.inspect();
        let schematic = &inspected["project"]["schematic"];
        let symbols = schematic["symbols"].as_array().unwrap();
        let references: Vec<_> = symbols.iter().map(|symbol| symbol["reference"].as_str().unwrap()).collect();
        assert_eq!(references, ["R1", "D1", "R2", "D2"]);
        assert_eq!(symbols[1]["kind"], "led");
        assert_eq!(symbols[1]["value"], "LED");
        assert_eq!(
            symbols[1]["pins"],
            json!([
                {"number": "1", "name": "Anode", "electrical_type": "passive", "x_nm": -(3 * schematic::GRID_NM), "y_nm": 0},
                {"number": "2", "name": "Cathode", "electrical_type": "passive", "x_nm": (3 * schematic::GRID_NM), "y_nm": 0},
            ])
        );
        assert_eq!(schematic["netlist"]["unconnected"].as_array().unwrap().len(), 8);
        let undone = s.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(undone["project"]["schematic"]["symbols"].as_array().unwrap().len(), 3);
        let redone = s.execute("edit.redo", &Value::Null).unwrap();
        assert_eq!(&redone["project"]["schematic"], schematic);
    }

    /// Exercise rejected input against the full inspection snapshot, including the revision and undo state.
    #[test]
    fn invalid_placement_leaves_the_project_and_history_unchanged() {
        let mut s = Session::default();
        assert!(!s.available(PLACE_RESISTOR));
        let unavailable = s.execute(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": s.revision()})).unwrap_err();
        assert_eq!(unavailable.code(), error_codes::ErrorCode::Unavailable);
        assert!(unavailable.to_string().contains("no project is open"), "{unavailable}");
        let valid = json!({"x_nm": 0, "y_nm": 0, "expected_revision": 1});
        s.execute("project.new", &json!({"name": "blinky"})).unwrap();
        let before = s.inspect();
        for (definition, code) in [(json!("unknown"), error_codes::ErrorCode::NotFound), (json!(1), error_codes::ErrorCode::InvalidParams)] {
            let params = json!({"definition": definition, "x_nm": 0, "y_nm": 0, "expected_revision": 1});
            let error = s.execute(PLACE_SYMBOL, &params).unwrap_err();
            assert_eq!(error.code(), code, "{params}");
            let reason = if definition.is_string() { "unknown symbol definition" } else { "`definition` must identify a native symbol" };
            assert!(error.to_string().contains(reason), "{params}: {error}");
            assert_eq!(s.inspect(), before);
        }
        let missing = s.execute(PLACE_SYMBOL, &valid).unwrap_err();
        assert_eq!(missing.code(), error_codes::ErrorCode::InvalidParams);
        assert!(missing.to_string().contains("needs `definition`"), "{missing}");
        for (params, reason) in [
            (json!({"x_nm": 0, "y_nm": 0}), "needs `expected_revision`"),
            (json!({"x_nm": "0", "y_nm": 0, "expected_revision": 1}), "`x_nm` must be a whole number of nanometers within the schematic bounds"),
            (json!({"x_nm": 0.25, "y_nm": 0, "expected_revision": 1}), "`x_nm` must be a whole number of nanometers within the schematic bounds"),
            (
                json!({"x_nm": MAX_CENTER_NM + 1, "y_nm": 0, "expected_revision": 1}),
                "`x_nm` must be a whole number of nanometers within the schematic bounds",
            ),
            (
                json!({"x_nm": 0, "y_nm": -MAX_CENTER_NM - 1, "expected_revision": 1}),
                "`y_nm` must be a whole number of nanometers within the schematic bounds",
            ),
            (json!({"x_nm": 0, "y_nm": 0, "expected_revision": 0}), "project changed"),
            (json!({"x_nm": 0, "y_nm": 0, "expected_revision": -1}), "`expected_revision` must be a nonnegative integer revision"),
            (json!({"x_nm": 0, "y_nm": 0, "expected_revision": 1, "extra": "pin"}), "has no parameter `extra`"),
        ] {
            let error = s.execute(PLACE_RESISTOR, &params).unwrap_err();
            let code = if reason == "project changed" { error_codes::ErrorCode::StaleRevision } else { error_codes::ErrorCode::InvalidParams };
            assert_eq!(error.code(), code, "{params}");
            assert!(error.to_string().contains(reason), "{params}: {error}");
            assert_eq!(s.inspect(), before);
        }
        s.execute(PLACE_RESISTOR, &valid).unwrap();
    }

    #[test]
    fn history_is_bounded() {
        let mut s = Session::default();
        for i in 0..MAX_HISTORY + 5 {
            s.execute("project.new", &json!({"name": i.to_string()})).unwrap();
        }
        assert_eq!(s.undo.len(), MAX_HISTORY);
    }
}

#[cfg(test)]
mod wiring_tests {
    use super::*;

    /// Build three placements, including two with coincident pins, without connecting any of them.
    fn three_resistors() -> Session {
        let mut session = Session::default();
        session.execute("project.new", &json!({"name": "wiring"})).unwrap();
        for x_nm in [0, 0, 20 * schematic::GRID_NM] {
            let params = json!({"x_nm": x_nm, "y_nm": 0, "connect_pins": false, "expected_revision": session.revision()});
            session.execute(PLACE_RESISTOR, &params).unwrap();
        }
        session
    }

    fn terminal(symbol: &str, number: &str) -> Value {
        json!({"symbol": symbol, "terminal": number})
    }

    #[test]
    fn explicit_wires_form_a_net_and_undo_restores_the_previous_membership() {
        let mut session = three_resistors();
        let a = terminal("symbol-2", "1");
        let b = terminal("symbol-3", "2");
        let c = terminal("symbol-4", "1");
        let initial = session.inspect();
        assert_eq!(initial["project"]["schematic"]["netlist"]["nets"], json!([]));
        assert_eq!(initial["project"]["schematic"]["netlist"]["unconnected"].as_array().unwrap().len(), 6);

        let first = session.execute(CONNECT_PINS, &json!({"from": b, "to": a, "expected_revision": 4})).unwrap();
        let second = session.execute(CONNECT_PINS, &json!({"from": c, "to": b, "expected_revision": 5})).unwrap();
        let schematic = &second["project"]["schematic"];
        let path = json!([{"x_nm": -5_080_000, "y_nm": 0}, {"x_nm": 5_080_000, "y_nm": 0}]);
        assert_eq!(schematic["wires"][0], json!({"id": "wire-5", "from": a, "to": b, "path": path}), "inspection reports the drawn route");
        assert_eq!(schematic["netlist"]["nets"], json!([{"name":"Net-0001","terminals": [a, b, c]}]));
        assert_eq!(schematic["netlist"]["unconnected"].as_array().unwrap().len(), 3);

        let undone = session.execute("edit.undo", &Value::Null).unwrap();
        assert_eq!(undone["project"]["schematic"], first["project"]["schematic"]);
        let redone = session.execute("edit.redo", &Value::Null).unwrap();
        assert_eq!(&redone["project"]["schematic"], schematic);
    }

    /// Invalid endpoints, reverse duplicates and stale requests must leave the full snapshot intact.
    #[test]
    fn rejected_connections_do_not_change_the_project() {
        let mut session = three_resistors();
        let a = terminal("symbol-2", "1");
        let b = terminal("symbol-3", "2");
        session.execute(CONNECT_PINS, &json!({"from": a, "to": b, "expected_revision": 4})).unwrap();
        let before = session.inspect();
        for params in [
            json!({"from": b, "to": a, "expected_revision": 5}),
            json!({"from": a, "to": a, "expected_revision": 5}),
            json!({"from": a, "to": terminal("symbol-999", "1"), "expected_revision": 5}),
            json!({"from": a, "to": terminal("symbol-4", "3"), "expected_revision": 5}),
            json!({"from": a, "to": terminal("symbol-04", "1"), "expected_revision": 5}),
            json!({"from": a, "to": {"symbol": "symbol-4", "terminal": "1", "extra": true}, "expected_revision": 5}),
            json!({"from": a, "to": terminal("symbol-4", "1"), "expected_revision": 4}),
        ] {
            assert!(session.execute(CONNECT_PINS, &params).is_err(), "{params}");
            assert_eq!(session.inspect(), before);
        }
    }
}

#[cfg(test)]
mod group_mirror_tests;
#[cfg(test)]
mod mirror_tests;
#[cfg(test)]
mod multiunit_tests;
