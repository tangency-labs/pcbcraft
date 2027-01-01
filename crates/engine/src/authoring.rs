//! Native library-item documents own validation and history independently of projects.
pub mod ball_grid;
#[cfg(test)]
mod basics_tests;
pub mod circular_array;
pub mod courtyard;
mod operations;
pub mod pin_edit;
pub mod pin_table;
pub mod publishing;
#[cfg(test)]
mod publishing_tests;
pub mod rectangle_resize;
pub mod remap;
#[cfg(test)]
mod symbol_source_tests;
use crate::{
    board::definition as footprint,
    library,
    schematic::{ElectricalType, Point, Shape, SwapGroups, SymbolDefinition, TextAlign},
};
pub use ball_grid::{JEDEC_SKIP_LETTERS, generate_identifiers, natural_cmp, natural_sort, row_label};
pub(crate) use operations::legacy_pin;
pub use operations::{next_number, number_in_use};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// Maximum editor document size, including metadata and stable primitive identities.
pub const MAX_BYTES: usize = 1 << 20;
const MAX_SYMBOL_OBJECTS: usize = 512;
const MAX_EXACT_SYMBOL_OBJECTS: usize = library::MAX_TERMINALS + library::MAX_SHAPES;
/// Maximum primitives in one footprint drawing; no document kind accepts more, so it also bounds object-ID lists.
pub const MAX_FOOTPRINT_OBJECTS: usize = footprint::MAX_PADS + footprint::MAX_ARTWORK + 256;
const _: () = assert!(MAX_FOOTPRINT_OBJECTS >= MAX_EXACT_SYMBOL_OBJECTS && MAX_EXACT_SYMBOL_OBJECTS >= MAX_SYMBOL_OBJECTS);
const FORMAT: &str = "pcbcraft-library-item/1";
const MULTI_UNIT_FORMAT: &str = "pcbcraft-library-item/2";
const NPTH_FORMAT: &str = "pcbcraft-library-item/3";
const SLOT_FORMAT: &str = "pcbcraft-library-item/4";
const PIN_FUNCTION_FORMAT: &str = "pcbcraft-library-item/5";
const EXACT_SYMBOL_FORMAT: &str = "pcbcraft-library-item/6";
const SHARED_CONTACT_FORMAT: &str = "pcbcraft-library-item/7";
const WIDE_SYMBOL_FORMAT: &str = "pcbcraft-library-item/8";
const PADSTACK_ITEM_FORMAT: &str = "pcbcraft-library-item/9";
const USER_ARTWORK_ITEM_FORMAT: &str = "pcbcraft-library-item/10";
/// Library item format 10 plus separate paste openings on a footprint pad.
const WINDOWED_PASTE_ITEM_FORMAT: &str = "pcbcraft-library-item/11";
/// A version-9 symbol draft, which may carry the symbol's own `source` provenance record.
const SOURCED_SYMBOL_FORMAT: &str = "pcbcraft-library-item/12";
/// Library item format 11 plus courtyard height bands or a courtyard requirement.
const COURTYARD_HEIGHT_ITEM_FORMAT: &str = "pcbcraft-library-item/13";
/// A version-10 symbol draft with optional simulation model bindings.
const SIMULATION_SYMBOL_FORMAT: &str = "pcbcraft-library-item/14";
/// A version-11 symbol draft with semiconductor model parameters.
const SEMICONDUCTOR_SYMBOL_FORMAT: &str = "pcbcraft-library-item/15";
/// Library item format 13 plus solid fill on closed silkscreen footprint artwork, which it requires.
/// It keeps every format 13 feature, all of them optional.
const FILLED_SILK_ITEM_FORMAT: &str = "pcbcraft-library-item/16";
/// Library item format 13 plus rule areas that let the nets of named pads through, which it
/// requires. Filled silkscreen artwork is optional here.
const PAD_NET_AREA_ITEM_FORMAT: &str = "pcbcraft-library-item/17";
/// Library item format 13 plus a finished-hole tolerance or press-fit, which it requires. Filled
/// silkscreen artwork and rule areas that allow pad nets are optional here.
const FINISHED_HOLE_ITEM_FORMAT: &str = "pcbcraft-library-item/18";
/// Format 19 requires a castellated pad and allows all format 18 features.
const CASTELLATED_ITEM_FORMAT: &str = "pcbcraft-library-item/19";
/// A version-12 symbol draft with explicit pin or gate swap groups.
const SWAP_GROUP_FORMAT: &str = "pcbcraft-library-item/20";
const HISTORY: usize = 64;
const DEFAULT_LICENSE: &str = "MIT OR Apache-2.0";

/// Explain why a chosen file that failed to decode as an editor item cannot be opened. The
/// document's `format` names what was chosen instead: a library manifest, a published definition
/// or another PCBcraft file each get a plain next step; other input keeps the decoder's detail.
fn not_an_item(bytes: &[u8], error: &str) -> String {
    let format = serde_json::from_slice::<serde_json::Value>(bytes).ok().and_then(|value| value["format"].as_str().map(str::to_owned));
    match format.as_deref() {
        Some(format) if format.starts_with("pcbcraft-library-item/") => format!("This library item could not be read: {error}"),
        Some(format) if format.starts_with("pcbcraft-library/") => {
            "This is a library manifest (library.json), not a library item. Add its folder in Parts Library with Add library to browse its items.".into()
        }
        Some(format) if format.starts_with("pcbcraft-footprint/") => {
            "This is a published footprint, not an editable library item. To edit it, add its library in Parts Library, select the footprint and choose Edit, or Edit copy if the library is read-only.".into()
        }
        Some(format) if format.starts_with("pcbcraft-symbol/") => {
            "This is a published symbol, not an editable library item. To edit it, add its library in Parts Library, select the symbol and choose Edit, or Edit copy if the library is read-only.".into()
        }
        Some(format) if format.starts_with("pcbcraft-") && format.len() <= 64 && format.bytes().all(|b| b.is_ascii_graphic()) => format!("This is a {format} file, not an editable library item (.pcitem.json)."),
        _ => format!("This file is not a PCBcraft library item (.pcitem.json): {error}"),
    }
}

/// A definition editor is distinct from schematic-sheet and board-placement editors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Symbol,
    Footprint,
}

/// Optional definition metadata uses the same authoring transaction as name and Value edits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolSettings {
    pub behavior: Option<library::Behavior>,
    pub defaults: Option<library::Defaults>,
    /// Omission preserves the binding; an explicit null clears it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_category")]
    pub category: Option<Option<library::parts::CategoryBinding>>,
    /// The symbol's own provenance record. Omission preserves it; an explicit null clears it.
    /// Recording one keeps the draft in the version-9 symbol format.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_source")]
    pub source: Option<Option<footprint::Source>>,
}

/// Preserve the distinction between an omitted source update and an explicit null.
fn present_source<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Option<footprint::Source>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

/// Preserve the distinction between an omitted category update and an explicit null.
fn present_category<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Option<library::parts::CategoryBinding>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

/// Preserve the distinction between an omitted assembly label update and an explicit null.
fn present_assembly_label<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Box<Option<footprint::AssemblyLabel>>>, D::Error> {
    Option::deserialize(deserializer).map(|label| Some(Box::new(label)))
}

/// Generated reference settings owned by the footprint definition, independent of board instances.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootprintReferenceSettings {
    pub enabled: bool,
    pub offset: Point,
}

/// Primitive identity survives renumbering; terminal/pad numbers remain electrical metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Primitive {
    Pin {
        number: String,
        name: Option<String>,
        electrical_type: ElectricalType,
        #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "library::authored_alternates")]
        alternates: Vec<crate::schematic::AlternatePinFunction>,
        /// A built-in pull (`up` or `down`) satisfies the missing-pull check on this net.
        /// Omission leaves the setting unspecified; explicit `none` declares no pull. Neither holds the net.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
        internal_pull: Option<crate::schematic::InternalPull>,
        /// Inclusive limits in ohms for external pulls, checked independently of `internal_pull`.
        /// Omit this field to skip resistance checks for this pin.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
        pull_resistance_range: Option<crate::schematic::PullResistanceRange>,
        at: Point,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        appearance: Option<crate::schematic::PinAppearance>,
    },
    Graphic {
        graphic: crate::library_graphics::Graphic,
    },
    Artwork {
        artwork: footprint::Artwork,
    },
    Line {
        from: Point,
        to: Point,
    },
    Rectangle {
        min: Point,
        max: Point,
    },
    Circle {
        center: Point,
        radius_nm: i64,
    },
    Text {
        at: Point,
        text: String,
        align: TextAlign,
    },
    Polyline {
        points: Vec<Point>,
    },
    Pad {
        pad: footprint::RectPad,
    },
    NonPlatedHole {
        hole: footprint::CircularNpth,
    },
    Outline {
        graphic: footprint::GraphicRect,
    },
    Silkscreen {
        path: footprint::SilkPath,
    },
}

impl Primitive {
    /// The grab anchor is independent of electrical numbering and graphical list order.
    pub fn anchor(&self) -> Point {
        match self {
            Self::Graphic { graphic } => graphic.anchor(),
            Self::Artwork { artwork } => artwork.graphic.anchor(),
            Self::Pin { at, .. } | Self::Text { at, .. } => *at,
            Self::Line { from, .. } => *from,
            Self::Rectangle { min, max } => Point {
                x_nm: ((i128::from(min.x_nm) + i128::from(max.x_nm)) / 2) as i64,
                y_nm: ((i128::from(min.y_nm) + i128::from(max.y_nm)) / 2) as i64,
            },
            Self::Circle { center, .. } => *center,
            Self::Polyline { points } => points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 }),
            Self::Pad { pad } => pad.center,
            Self::NonPlatedHole { hole } => hole.center,
            Self::Outline { graphic } => graphic.center,
            Self::Silkscreen { path } => path.points.first().copied().unwrap_or(Point { x_nm: 0, y_nm: 0 }),
        }
    }

    /// Translate one primitive without changing its number or orientation. Arithmetic overflow
    /// is rejected before a command reaches native geometry validation.
    pub fn translated(&self, delta: Point) -> Result<Self, String> {
        let at = |p: Point| {
            Ok::<_, String>(Point {
                x_nm: p.x_nm.checked_add(delta.x_nm).ok_or("X coordinate overflow.")?,
                y_nm: p.y_nm.checked_add(delta.y_nm).ok_or("Y coordinate overflow.")?,
            })
        };
        Ok(match self {
            Self::Graphic { graphic } => Self::Graphic {
                graphic: graphic.transformed(crate::library_graphics::Transform {
                    pivot: Point { x_nm: 0, y_nm: 0 },
                    offset: delta,
                    quarter_turns: 0,
                    mirror_x: false,
                    mirror_y: false,
                })?,
            },
            Self::Artwork { artwork } => Self::Artwork {
                artwork: footprint::Artwork {
                    graphic: artwork.graphic.transformed(crate::library_graphics::Transform {
                        pivot: Point { x_nm: 0, y_nm: 0 },
                        offset: delta,
                        quarter_turns: 0,
                        mirror_x: false,
                        mirror_y: false,
                    })?,
                    purpose: artwork.purpose,
                    height_min_nm: artwork.height_min_nm,
                    height_max_nm: artwork.height_max_nm,
                },
            },
            Self::Pin { number, name, electrical_type, alternates, internal_pull, pull_resistance_range, at: p, appearance } => Self::Pin {
                number: number.clone(),
                name: name.clone(),
                electrical_type: *electrical_type,
                alternates: alternates.clone(),
                internal_pull: *internal_pull,
                pull_resistance_range: *pull_resistance_range,
                at: at(*p)?,
                appearance: appearance.clone(),
            },
            Self::Line { from, to } => Self::Line { from: at(*from)?, to: at(*to)? },
            Self::Rectangle { min, max } => Self::Rectangle { min: at(*min)?, max: at(*max)? },
            Self::Circle { center, radius_nm } => Self::Circle { center: at(*center)?, radius_nm: *radius_nm },
            Self::Text { at: p, text, align } => Self::Text { at: at(*p)?, text: text.clone(), align: *align },
            Self::Polyline { points } => Self::Polyline { points: points.iter().map(|p| at(*p)).collect::<Result<_, _>>()? },
            Self::Pad { pad } => {
                let mut pad = pad.clone();
                pad.center = at(pad.center)?;
                Self::Pad { pad }
            }
            Self::NonPlatedHole { hole } => Self::NonPlatedHole { hole: footprint::CircularNpth { center: at(hole.center)?, ..hole.clone() } },
            Self::Outline { graphic } => {
                let mut graphic = graphic.clone();
                graphic.center = at(graphic.center)?;
                Self::Outline { graphic }
            }
            Self::Silkscreen { path } => {
                let mut path = path.clone();
                path.points = path.points.iter().map(|p| at(*p)).collect::<Result<_, _>>()?;
                Self::Silkscreen { path }
            }
        })
    }
}

/// Identity and metadata of a generated footprint draft; see [`Item::generated_footprint`].
pub(crate) struct GeneratedIdentity<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// Editable source summary recording how the geometry was produced.
    pub source: String,
    pub reference_prefix: &'a str,
    pub default_value: &'a str,
}

/// An original item or explicit fork. Descriptive provenance never grants source write permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    format: String,
    pub kind: Kind,
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub license: String,
    pub source: String,
    pub reference_prefix: String,
    pub default_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior: Option<library::Behavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<library::Defaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<library::parts::CategoryBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    /// Optional model binding. Its terminal IDs and parameters are validated when publishing a symbol.
    pub simulation: Option<library::SimulationBinding>,
    #[serde(default, skip_serializing_if = "SwapGroups::is_empty")]
    swap_groups: SwapGroups,
    pub unit: String,
    /// Native drawing order, whose first entry remains the default independently of the active editor unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_order: Vec<String>,
    /// Inactive symbol units retain their stable primitive IDs and complete editable geometry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "unique_units")]
    pub other_units: BTreeMap<String, BTreeMap<u64, Primitive>>,
    pub reference_font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_offset: Option<Point>,
    /// Optional assembly label defaults: position, rotation and text size. An optional record in
    /// every footprint editor format, so adding or removing it never changes the format.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::board::reference::present")]
    pub assembly_label: Option<footprint::AssemblyLabel>,
    /// Read-only provenance from a forked footprint, independent of its editable source summary.
    /// For a symbol it is the definition's own `source` record, kept across edits and forks and
    /// written back only by the version-9 symbol format.
    pub original_source: Option<footprint::Source>,
    /// Exact fork origin for project preview and apply, independent of editable source text.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub(crate) forked_footprint: Option<library::parts::Reference>,
    /// The exact symbol a fork was made from, which a Project-only symbol copy may replace.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub(crate) forked_symbol: Option<library::parts::Reference>,
    /// A footprint flag the library check uses to report pads drawn without a courtyard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", deserialize_with = "footprint::present_true")]
    pub courtyard_required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_layers: Vec<crate::board::user_artwork::Layer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_artwork: Vec<crate::board::user_artwork::Artwork>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<crate::board::user_artwork::Field>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub process: Option<crate::board::pad_process::Process>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline_cutouts: Vec<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline_segments: Vec<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mechanical_slots: Vec<crate::board::slot::MechanicalSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Footprint-local physical pad groups. Omission defaults to no declared groups.
    pub net_ties: Vec<crate::board::pad_groups::Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// Footprint-local internal jumper groups. Omission defaults to no declared jumpers.
    pub jumper_groups: Vec<crate::board::pad_groups::Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_areas: Vec<crate::board::footprint_rule_area::RuleArea>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<crate::board::footprint_assets::Asset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_body_models: Vec<crate::board::footprint_assets::BodyModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_images: Vec<crate::board::footprint_assets::ReferenceImage>,
    allocation: Allocation,
    #[serde(deserialize_with = "unique_objects")]
    pub objects: BTreeMap<u64, Primitive>,
    /// Set when an edit moved this symbol draft to format 8 from a format without shared
    /// contacts. Later edits in this session keep refusing coincident pins; Undo restores the
    /// earlier value with the earlier draft. Not saved: a reopened draft follows format 8.
    #[serde(skip)]
    refuses_shared_contacts: bool,
}

/// Persist allocation watermarks outside undo so save/reopen cannot reuse deleted object IDs
/// or content revisions that were already observed by an exported definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Allocation {
    object: u64,
    revision: u32,
}

/// Reject duplicate or aliased object keys before a decoder could silently discard geometry.
fn unique_objects<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<u64, Primitive>, D::Error> {
    struct Objects;
    impl<'de> serde::de::Visitor<'de> for Objects {
        type Value = BTreeMap<u64, Primitive>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique canonical positive primitive IDs")
        }
        /// Validate every object key before accepting its associated primitive.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            use serde::de::Error as _;
            let mut objects = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                let id = key.parse::<u64>().map_err(A::Error::custom)?;
                if id == 0 || id.to_string() != key || objects.len() >= MAX_FOOTPRINT_OBJECTS || objects.contains_key(&id) {
                    return Err(A::Error::custom("Duplicate, noncanonical or excessive primitive ID."));
                }
                objects.insert(id, map.next_value()?);
            }
            Ok(objects)
        }
    }
    deserializer.deserialize_map(Objects)
}

/// Decode inactive drawings without discarding duplicate unit names or primitive identities.
fn unique_units<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, BTreeMap<u64, Primitive>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Objects(#[serde(deserialize_with = "unique_objects")] BTreeMap<u64, Primitive>);
    struct Units;
    impl<'de> serde::de::Visitor<'de> for Units {
        type Value = BTreeMap<String, BTreeMap<u64, Primitive>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique bounded inactive symbol units")
        }
        /// Validate names and the bounded primitive maps before retaining each drawing.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            use serde::de::Error as _;
            let mut units = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if !footprint::valid_id(&key) || units.len() >= 31 || units.contains_key(&key) {
                    return Err(A::Error::custom("Duplicate, invalid or excessive unit identity."));
                }
                units.insert(key, map.next_value::<Objects>()?.0);
            }
            Ok(units)
        }
    }
    deserializer.deserialize_map(Units)
}

/// Default JEDEC skip-letter flag for ball-grid array numbering.
fn default_true() -> bool {
    true
}

/// Numbering policy for electrical primitives created by [`Action::Array`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArrayNumbering {
    /// Increment trailing digits while keeping any existing prefix (`next_number`).
    Sequential,
    /// Ball-grid array numbering: row letters (`A..Z`, then `AA..`) and 1-based column numbers.
    BallGrid {
        /// Omit JEDEC skip letters (`I`, `O`, `Q`, `S`, `X`, `Z`) from row labels.
        #[serde(default = "default_true")]
        skip_jedec: bool,
    },
}

/// Readable summary of one authoring transaction, returned for both dry-run previews and applied edits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub operation: String,
    pub dry_run: bool,
    pub changed: bool,
    pub summary: String,
    pub before_revision: u64,
    pub after_revision: u64,
    pub before_object_count: usize,
    pub after_object_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_pads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renamed_pads: Vec<String>,
}

/// Validated transactions shared by forms, canvas tools and live MCP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Select a drawing without changing the identities of its primitives or logical terminals.
    SelectUnit {
        unit: String,
    },
    /// Add an empty draft drawing under a new stable identity and select it.
    AddUnit {
        unit: String,
    },
    Insert {
        primitive: Primitive,
    },
    Replace {
        object: u64,
        primitive: Primitive,
    },
    ReplaceMany {
        primitives: BTreeMap<u64, Primitive>,
    },
    /// Resize one rectangle to `min`/`max` and move the symbol pins attached to each side that
    /// moves, as one step; `shape_only` resizes the rectangle alone (see [`rectangle_resize::plan`]).
    ResizeRectangle {
        object: u64,
        min: Point,
        max: Point,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shape_only: bool,
    },
    /// Change, add and remove symbol pins in any unit as one transaction, keeping terminal numbers.
    EditPins {
        changes: Vec<pin_edit::PinChange>,
    },
    /// Renumber explicitly selected logical pins simultaneously, including shared unit appearances.
    RemapPins {
        pins: Vec<remap::PinRemap>,
    },
    /// Replace every unit of a symbol with the units of a validated pin table: one body and the
    /// stated pins per unit, laid out by [`pin_table::layout_units`]. Undo restores the old units.
    GenerateFromPinTable {
        pins: Vec<pin_table::PlannedPin>,
    },
    Delete {
        objects: Vec<u64>,
    },
    Transform {
        objects: Vec<u64>,
        transform: crate::library_graphics::Transform,
    },
    /// Rebase the drawing and its footprint-local geometry at the given anchor.
    SetOrigin {
        at: Point,
    },
    Duplicate {
        objects: Vec<u64>,
        offset: Point,
    },
    Paste {
        primitives: Vec<Primitive>,
        offset: Point,
    },
    Array {
        objects: Vec<u64>,
        columns: u16,
        rows: u16,
        column_step: Point,
        row_step: Point,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        numbering: Option<ArrayNumbering>,
    },
    /// Repeat pads around a circle as one step; see [`circular_array::Circle`].
    CircularArray {
        objects: Vec<u64>,
        circle: circular_array::Circle,
    },
    Metadata {
        name: String,
        license: String,
        source: String,
        reference_prefix: String,
        default_value: String,
        #[serde(default)]
        symbol_settings: Option<SymbolSettings>,
        #[serde(default)]
        footprint_reference: Option<FootprintReferenceSettings>,
        /// Footprints only: set or clear the flag that makes the library check require a courtyard.
        #[serde(default)]
        courtyard_required: Option<bool>,
        /// Omission preserves the assembly label settings; an explicit null resets them to the defaults.
        /// Boxed so this rare edit does not enlarge every action.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_assembly_label")]
        assembly_label: Option<Box<Option<footprint::AssemblyLabel>>>,
    },
    /// Replace the parameters of the symbol's existing semiconductor model.
    SetSimulationParameters {
        parameters: BTreeMap<String, String>,
    },
    /// Replace the footprint-local layer catalog and its artwork in one undoable edit.
    SetUserArtwork {
        user_layers: Vec<crate::board::user_artwork::Layer>,
        layer_artwork: Vec<crate::board::user_artwork::Artwork>,
    },
    /// Replace the Board Outline cutouts and optionally its open paths.
    SetFootprintOutline {
        outline_cutouts: Vec<Vec<Point>>,
        #[serde(default)]
        outline_segments: Option<Vec<Vec<Point>>>,
    },
    /// Replace the named footprint fields, keeping artwork bindings valid.
    SetFootprintFields {
        fields: Vec<crate::board::user_artwork::Field>,
    },
    /// Set or clear the footprint default for pad zone connections.
    SetFootprintProcess {
        process: Option<crate::board::pad_process::Process>,
    },
    /// Replace linked assets and their reference placements together.
    SetFootprintAssets {
        assets: Vec<crate::board::footprint_assets::Asset>,
        imported_body_models: Vec<crate::board::footprint_assets::BodyModel>,
        reference_images: Vec<crate::board::footprint_assets::ReferenceImage>,
    },
    /// Replace the named electrical pad groups in the footprint.
    SetFootprintPadGroups {
        net_ties: Vec<crate::board::pad_groups::Group>,
        jumper_groups: Vec<crate::board::pad_groups::Group>,
    },
    /// Replace the footprint-owned copper exclusion areas.
    SetFootprintRuleAreas {
        rule_areas: Vec<crate::board::footprint_rule_area::RuleArea>,
    },
    /// Replace the finished non-plated slots on the footprint.
    SetMechanicalSlots {
        mechanical_slots: Vec<crate::board::slot::MechanicalSlot>,
    },
    /// Generate a closed courtyard polygon enclosing pads and optional body graphics.
    GenerateCourtyard {
        clearance_nm: i64,
        #[serde(default)]
        source: courtyard::CourtyardSource,
        #[serde(default = "courtyard::default_stroke_nm")]
        stroke_nm: i64,
        #[serde(default = "courtyard::default_replace_existing")]
        replace_existing: bool,
        /// When replaced outlines carry different height bands, give the new outline none
        /// instead of refusing; a single shared band is always kept.
        #[serde(default)]
        discard_height_bands: bool,
    },
    Undo,
    Redo,
}

impl Item {
    /// Exchange the active unit's objects for those of the other unit `unit`. Returns false and
    /// changes nothing when no other unit has that name.
    pub fn show_unit(&mut self, unit: &str) -> bool {
        let Some((unit, objects)) = self.other_units.remove_entry(unit) else { return false };
        self.other_units.insert(std::mem::replace(&mut self.unit, unit), std::mem::replace(&mut self.objects, objects));
        true
    }

    /// The library-item document format this draft carries (read by tests outside this module).
    #[cfg(test)]
    pub(crate) fn format(&self) -> &str {
        &self.format
    }

    /// Resolve an authored symbol through the same native parser used for pinned copies.
    /// Footprint documents return an error rather than producing a placeholder symbol.
    pub fn symbol(&self) -> Result<Arc<SymbolDefinition>, String> {
        if self.kind != Kind::Symbol {
            return Err("This document is a footprint.".into());
        }
        library::read_saved_copy(self.native()?)
    }

    /// Resolve physical authoring data for the shared board painter and native export.
    pub fn footprint(&self) -> Result<footprint::FootprintDefinition, String> {
        if self.kind != Kind::Footprint {
            return Err("This document is a symbol.".into());
        }
        serde_json::from_value(self.native()?).map_err(|e| e.to_string())
    }

    /// Resolve a footprint draft for editor previews and defaults through draft validation, so a
    /// draft that has no pads or holes yet still resolves. Export and pinned copies use `footprint`.
    pub fn draft_footprint(&self) -> Result<footprint::FootprintDefinition, String> {
        if self.kind != Kind::Footprint {
            return Err("This document is a symbol.".into());
        }
        serde_json::from_value(self.native_mode(true)?).map_err(|e| e.to_string())
    }

    /// Create an original starting definition with a fresh portable identity.
    pub fn new(kind: Kind) -> Result<Self, String> {
        let mut bytes = [0_u8; 16];
        crate::id_entropy::fill(&mut bytes).map_err(|e| e.to_string())?;
        let id = format!("item-{}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        let mut item = Self {
            format: FORMAT.into(),
            kind,
            library: "user".into(),
            id,
            revision: 1,
            name: if kind == Kind::Symbol { "Custom symbol" } else { "Custom footprint" }.into(),
            license: DEFAULT_LICENSE.into(),
            source: "Original user-authored definition".into(),
            reference_prefix: "U".into(),
            default_value: "Custom part".into(),
            behavior: None,
            defaults: None,
            category: None,
            simulation: None,
            swap_groups: SwapGroups::default(),
            unit: "main".into(),
            unit_order: Vec::new(),
            other_units: BTreeMap::new(),
            reference_font: None,
            reference_offset: None,
            assembly_label: None,
            original_source: None,
            forked_footprint: None,
            forked_symbol: None,
            courtyard_required: false,
            user_layers: Vec::new(),
            layer_artwork: Vec::new(),
            fields: Vec::new(),
            process: None,
            outline_cutouts: Vec::new(),
            outline_segments: Vec::new(),
            mechanical_slots: Vec::new(),
            net_ties: Vec::new(),
            jumper_groups: Vec::new(),
            rule_areas: Vec::new(),
            assets: Vec::new(),
            imported_body_models: Vec::new(),
            reference_images: Vec::new(),
            allocation: Allocation { object: 3, revision: 1 },
            objects: BTreeMap::new(),
            refuses_shared_contacts: false,
        };
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        if kind == Kind::Symbol {
            item.objects.insert(
                1,
                Primitive::Pin {
                    number: "1".into(),
                    name: Some("IN".into()),
                    electrical_type: ElectricalType::Passive,
                    alternates: Vec::new(),
                    internal_pull: None,
                    pull_resistance_range: None,
                    at: point(-5_080_000, 0),
                    appearance: Some(crate::schematic::PinAppearance::default()),
                },
            );
            item.objects.insert(2, Primitive::Rectangle { min: point(-2_540_000, -2_540_000), max: point(2_540_000, 2_540_000) });
            item.objects.insert(
                3,
                Primitive::Pin {
                    number: "2".into(),
                    name: Some("OUT".into()),
                    electrical_type: ElectricalType::Passive,
                    alternates: Vec::new(),
                    internal_pull: None,
                    pull_resistance_range: None,
                    at: point(5_080_000, 0),
                    appearance: Some(crate::schematic::PinAppearance { orientation: crate::schematic::PinOrientation::Left, ..Default::default() }),
                },
            );
        } else {
            for (id, x_nm) in [(1, -500_000), (2, 500_000)] {
                item.objects.insert(
                    id,
                    Primitive::Pad {
                        pad: footprint::RectPad {
                            number: id.to_string(),
                            center: point(x_nm, 0),
                            width_nm: 500_000,
                            height_nm: 600_000,
                            rotation: 0,
                            shape: footprint::PadShape::RoundedRectangle,
                            copper: footprint::CopperBinding::ComponentSide,
                            corner_radius_nm: 125_000,
                            drill_nm: None,
                            plated_slot: None,
                            machining: Vec::new(),
                            opposite_copper: None,
                            pad_stack: None,
                            process: None,
                            castellated: false,
                            finished_hole: None,
                        },
                    },
                );
            }
            item.objects.insert(
                3,
                Primitive::Outline {
                    graphic: footprint::GraphicRect {
                        purpose: footprint::GraphicPurpose::Fabrication,
                        center: point(0, 0),
                        width_nm: 1_600_000,
                        height_nm: 800_000,
                        rotation: 0,
                        height_min_nm: None,
                        height_max_nm: None,
                    },
                },
            );
        }
        item.allocation.object = item.objects.keys().next_back().copied().unwrap_or(0);
        item.validate()?;
        Ok(item)
    }

    /// Build an original footprint draft from generated primitives, numbered 1, 2, … in the
    /// given order, in the smallest footprint format that stores them.
    ///
    /// The draft takes the explicit `id` and `name`; nothing is derived from the display name.
    /// Errors come from the native footprint validation, such as an invalid ID or name, a
    /// reference prefix over four bytes, or geometry outside the footprint limits.
    pub(crate) fn generated_footprint(identity: GeneratedIdentity<'_>, primitives: Vec<Primitive>) -> Result<Self, String> {
        let mut item = Self::new(Kind::Footprint)?;
        item.id = identity.id.into();
        item.name = identity.name.into();
        item.source = identity.source;
        item.reference_prefix = identity.reference_prefix.into();
        item.default_value = identity.default_value.into();
        item.objects = (1..).zip(primitives).collect();
        item.allocation.object = item.objects.keys().next_back().copied().unwrap_or(0);
        item.format = item.footprint_format().into();
        item.validate()?;
        item.footprint()?;
        Ok(item)
    }

    /// Fork an exact symbol under a new identity, leaving its source and placed copies unchanged.
    pub fn from_symbol(definition: &SymbolDefinition) -> Result<Self, String> {
        Self::read_symbol(definition, true)
    }

    /// Reconstruct a published symbol without migrating its drawing or changing terminal/unit IDs.
    /// Primitive IDs are allocated in native unit, pin and drawing order for this session.
    pub fn edit_symbol(definition: &SymbolDefinition) -> Result<Self, String> {
        Self::read_symbol(definition, false)
    }

    /// Attribute the pinned source, independently of editable draft metadata.
    pub(crate) fn symbol_license(definition: &SymbolDefinition) -> String {
        if let Some(provenance) = &definition.provenance {
            return provenance.license.clone();
        }
        let original = if definition.library == "starter" { library::compatibility::starter() } else { library::basic_components() }
            .symbol_revision(&definition.id, definition.revision())
            .cloned();
        let known_original = original.as_ref().is_some_and(|original| {
            serde_json::to_value(library::saved_copy(definition))
                .ok()
                .is_some_and(|value| serde_json::to_value(library::saved_copy(original)).ok() == Some(value))
        });
        if known_original { DEFAULT_LICENSE.into() } else { "Not recorded".into() }
    }

    /// Share reconstruction with explicit forks, limiting legacy lead integration to the copy path.
    fn read_symbol(definition: &SymbolDefinition, fork: bool) -> Result<Self, String> {
        let mut item = Self::new(Kind::Symbol)?;
        item.objects.clear();
        item.name = copy_name(&definition.name);
        item.source = format!("Fork of {}/{} at revision {}", definition.library, definition.id, definition.revision());
        item.license = Self::symbol_license(definition);
        item.reference_prefix = definition.reference_prefix().into();
        item.default_value = definition.default_value().into();
        item.unit = definition.unit_id().into();
        item.unit_order =
            if definition.units.len() > 1 { definition.units.iter().map(|unit| unit.unit_id().to_owned()).collect() } else { Vec::new() };
        item.behavior = definition.behavior.clone();
        item.defaults = definition.defaults.clone();
        item.category = definition.category.clone();
        item.simulation = definition.simulation.clone();
        item.original_source = definition.source.clone();
        item.swap_groups = definition.swap_groups().clone();
        item.allocation.object = 0;
        for unit in &definition.units {
            let mut consumed = std::collections::BTreeSet::new();
            for pin in unit.pins() {
                item.objects.insert(
                    item.allocation.object + item.objects.len() as u64 + 1,
                    Primitive::Pin {
                        number: pin.number.clone(),
                        name: pin.name.clone(),
                        electrical_type: pin.electrical_type,
                        alternates: pin.alternates.clone(),
                        internal_pull: pin.internal_pull,
                        pull_resistance_range: pin.pull_resistance_range,
                        at: pin.offset,
                        appearance: pin.appearance.clone().or_else(|| fork.then(|| operations::legacy_pin(unit, pin, &mut consumed)).flatten()),
                    },
                );
            }
            for (index, shape) in unit.drawing.iter().enumerate() {
                if consumed.contains(&index) {
                    continue;
                }
                let primitive = match shape {
                    Shape::Graphic(graphic) => Primitive::Graphic { graphic: graphic.clone() },
                    Shape::Line(a, b) => Primitive::Line { from: *a, to: *b },
                    Shape::Rect(a, b) => Primitive::Rectangle { min: *a, max: *b },
                    Shape::Circle(at, r) => Primitive::Circle { center: *at, radius_nm: *r },
                    Shape::Polyline(points) => Primitive::Polyline { points: points.clone() },
                    Shape::Text(at, text, align) => Primitive::Text { at: *at, text: text.clone(), align: *align },
                };
                item.objects.insert(item.allocation.object + item.objects.len() as u64 + 1, primitive);
            }
            item.allocation.object = item.objects.keys().next_back().copied().unwrap_or(item.allocation.object);
            item.other_units.insert(unit.unit_id().to_owned(), std::mem::take(&mut item.objects));
        }
        item.objects = item.other_units.remove(&item.unit).ok_or("Missing default symbol unit.")?;
        if !item.other_units.is_empty() {
            item.format = MULTI_UNIT_FORMAT.into();
        }
        match definition.format() {
            library::SWAP_GROUP_FORMAT => item.format = SWAP_GROUP_FORMAT.into(),
            library::SYMBOL_FORMAT_V10 => item.format = SIMULATION_SYMBOL_FORMAT.into(),
            library::SYMBOL_FORMAT_V11 => item.format = SEMICONDUCTOR_SYMBOL_FORMAT.into(),
            library::SYMBOL_FORMAT_V13 => {
                item.format = if definition.swap_groups().is_empty() { SEMICONDUCTOR_SYMBOL_FORMAT } else { SWAP_GROUP_FORMAT }.into();
            }
            library::SYMBOL_FORMAT_V9 => item.format = SOURCED_SYMBOL_FORMAT.into(),
            library::SYMBOL_FORMAT_V8 => item.format = WIDE_SYMBOL_FORMAT.into(),
            library::SYMBOL_FORMAT_V7 => item.format = SHARED_CONTACT_FORMAT.into(),
            library::SYMBOL_FORMAT_V6 => item.format = EXACT_SYMBOL_FORMAT.into(),
            library::SYMBOL_FORMAT_V5 => item.format = PIN_FUNCTION_FORMAT.into(),
            _ => {}
        }
        if fork {
            item.forked_symbol = (!definition.library.is_empty()).then(|| library::parts::Reference {
                library: definition.library.clone(),
                id: definition.id.clone(),
                revision: definition.revision(),
            });
        } else {
            item.library = definition.library.clone();
            item.id = definition.id.clone();
            item.name = definition.name.clone();
            item.revision = definition.revision();
            item.allocation.revision = item.revision;
            item.source = format!("Published {}/{} r{}", item.library, item.id, item.revision);
        }
        item.validate()?;
        Ok(item)
    }

    /// Fork physical data while retaining its license and source; the original receives no writes.
    pub fn from_footprint(definition: &footprint::FootprintDefinition) -> Result<Self, String> {
        let mut item = Self::read_footprint(definition)?;
        item.forked_footprint =
            Some(library::parts::Reference { library: definition.library.clone(), id: definition.id.clone(), revision: definition.revision });
        item.name = copy_name(&definition.name);
        item.source =
            bounded_text(format!("Fork of {}/{} r{}; {}", definition.library, definition.id, definition.revision, definition.source.reference), 2048);
        item.validate()?;
        Ok(item)
    }

    /// Reconstruct geometry before choosing fork or published metadata. Intermediate copy labels
    /// cannot invalidate an otherwise editable published definition at its source-text limit.
    /// Refuses a definition with an orientation statement, which the editor cannot keep yet.
    fn read_footprint(definition: &footprint::FootprintDefinition) -> Result<Self, String> {
        // The editor cannot carry an orientation statement yet; refuse rather than drop it.
        if definition.orientation.is_some() {
            return Err("This footprint states an assembly orientation, which the editor cannot keep yet.".into());
        }
        let mut item = Self::new(Kind::Footprint)?;
        item.objects.clear();
        item.license = definition.license.clone();
        item.reference_font = definition.reference.clone();
        item.reference_offset = definition.reference_offset;
        item.courtyard_required = definition.courtyard_required;
        item.assembly_label = definition.assembly_label;
        item.original_source = Some(definition.source.clone());
        item.user_layers.clone_from(&definition.user_layers);
        item.layer_artwork.clone_from(&definition.layer_artwork);
        item.fields.clone_from(&definition.fields);
        item.process = definition.process;
        item.outline_cutouts.clone_from(&definition.outline_cutouts);
        item.outline_segments.clone_from(&definition.outline_segments);
        item.mechanical_slots.clone_from(&definition.mechanical_slots);
        item.net_ties.clone_from(&definition.net_ties);
        item.jumper_groups.clone_from(&definition.jumper_groups);
        item.rule_areas.clone_from(&definition.rule_areas);
        item.assets.clone_from(&definition.assets);
        item.imported_body_models.clone_from(&definition.imported_body_models);
        item.reference_images.clone_from(&definition.reference_images);
        for primitive in definition
            .pads
            .iter()
            .cloned()
            .map(|pad| Primitive::Pad { pad })
            .chain(definition.non_plated_holes.iter().cloned().map(|hole| Primitive::NonPlatedHole { hole }))
            .chain(definition.graphics.iter().cloned().map(|graphic| Primitive::Outline { graphic }))
            .chain(definition.artwork.iter().cloned().map(|artwork| Primitive::Artwork { artwork }))
            .chain(definition.silkscreen.iter().cloned().map(|path| Primitive::Silkscreen { path }))
        {
            item.objects.insert(item.objects.len() as u64 + 1, primitive);
        }
        item.allocation.object = item.objects.keys().next_back().copied().unwrap_or(0);
        item.format = item.footprint_format().into();
        Ok(item)
    }

    /// Re-derive the editor format after a direct test mutation of footprint primitives.
    #[cfg(test)]
    pub(crate) fn refresh_footprint_format(&mut self) {
        if self.kind == Kind::Footprint {
            self.format = self.footprint_format().into();
        }
    }

    /// Whether the draft contains at least one courtyard outline or courtyard artwork primitive.
    pub(crate) fn has_courtyard(&self) -> bool {
        self.objects.values().any(courtyard::is_courtyard_primitive)
    }

    /// Whether the draft records a courtyard height band or requires a courtyard;
    /// [`COURTYARD_HEIGHT_ITEM_FORMAT`], [`FILLED_SILK_ITEM_FORMAT`],
    /// [`PAD_NET_AREA_ITEM_FORMAT`], [`FINISHED_HOLE_ITEM_FORMAT`] and [`CASTELLATED_ITEM_FORMAT`] carry these fields.
    fn has_courtyard_height_content(&self) -> bool {
        self.courtyard_required
            || self.objects.values().any(|object| match object {
                Primitive::Artwork { artwork } => artwork.has_height(),
                Primitive::Outline { graphic } => graphic.has_height(),
                _ => false,
            })
    }

    /// Select the lowest editor format preserving all hole and pad-stack primitives in the draft.
    /// Choose the authoring format that can retain the complete definition, including analytic lands and pad groups.
    /// Castellated pads select format 19. Otherwise use the first applicable format below.
    /// A hole tolerance or press-fit selects format 18, which keeps every other feature.
    /// A rule area that allows pad nets selects format 17, which keeps every other feature.
    /// Filled silkscreen artwork selects format 16, which keeps every format 13 feature. Courtyard height content
    /// selects format 13 (keeping every format 11 feature); separate paste openings select format 11 (keeping every
    /// format 10 feature), so drafts without any of them keep their existing format and bytes.
    fn footprint_format(&self) -> &'static str {
        if self.objects.values().any(|object| matches!(object, Primitive::Pad { pad } if pad.castellated)) {
            return CASTELLATED_ITEM_FORMAT;
        }
        if self.objects.values().any(|object| match object {
            Primitive::Pad { pad } => pad.finished_hole.is_some(),
            Primitive::NonPlatedHole { hole } => hole.finished_hole.is_some(),
            _ => false,
        }) {
            return FINISHED_HOLE_ITEM_FORMAT;
        }
        if self.rule_areas.iter().any(|area| !area.allow_pad_nets.is_empty()) {
            return PAD_NET_AREA_ITEM_FORMAT;
        }
        if self.objects.values().any(|object| matches!(object, Primitive::Artwork { artwork } if artwork.filled())) {
            return FILLED_SILK_ITEM_FORMAT;
        }
        if self.has_courtyard_height_content() {
            return COURTYARD_HEIGHT_ITEM_FORMAT;
        }
        if self.objects.values().any(|object| matches!(object, Primitive::Pad { pad } if pad.has_paste_openings())) {
            return WINDOWED_PASTE_ITEM_FORMAT;
        }
        if !self.user_layers.is_empty()
            || !self.layer_artwork.is_empty()
            || !self.fields.is_empty()
            || self.process.is_some()
            || self.objects.values().any(|object| match object {
                Primitive::Pad { pad } => pad.process.is_some() || pad.has_concave_polygon() || pad.has_analytic_lands() || !pad.machining.is_empty(),
                Primitive::NonPlatedHole { hole } => !hole.machining.is_empty(),
                _ => false,
            })
            || !self.outline_cutouts.is_empty()
            || !self.outline_segments.is_empty()
            || !self.mechanical_slots.is_empty()
            || !self.net_ties.is_empty()
            || !self.jumper_groups.is_empty()
            || !self.rule_areas.is_empty()
            || !self.assets.is_empty()
            || !self.imported_body_models.is_empty()
            || !self.reference_images.is_empty()
        {
            return USER_ARTWORK_ITEM_FORMAT;
        }
        if self.objects.values().any(|object| matches!(object, Primitive::Pad { pad } if pad.pad_stack.is_some() || pad.opposite_copper.is_some())) {
            return PADSTACK_ITEM_FORMAT;
        }
        let mut format = FORMAT;
        for object in self.objects.values() {
            match object {
                Primitive::Pad { pad } if pad.plated_slot.is_some() => return SLOT_FORMAT,
                Primitive::NonPlatedHole { .. } => format = NPTH_FORMAT,
                _ => {}
            }
        }
        format
    }

    /// Reopen an exact footprint, numbering primitives deterministically and retaining pad IDs.
    pub fn edit_footprint(definition: &footprint::FootprintDefinition) -> Result<Self, String> {
        let mut item = Self::read_footprint(definition)?;
        item.library = definition.library.clone();
        item.id = definition.id.clone();
        item.name = definition.name.clone();
        item.source = definition.source.reference.clone();
        item.revision = definition.revision;
        item.allocation.revision = item.revision;
        item.validate()?;
        Ok(item)
    }

    /// Derive a native definition through existing validators. Cross-kind primitives, duplicated
    /// electrical identities and unsupported geometry fail rather than being silently omitted.
    pub fn native(&self) -> Result<Value, String> {
        self.native_mode(false)
    }
    /// Check whether the draft requires the alternate-function editor format, including inactive units.
    fn has_alternate_functions(&self) -> bool {
        self.objects
            .values()
            .chain(self.other_units.values().flat_map(BTreeMap::values))
            .any(|p| matches!(p, Primitive::Pin { alternates, .. } if !alternates.is_empty()))
    }

    /// Validate draft and native definitions through the same path. Newly authored symbols
    /// and footprints use their current native formats regardless of optional records.
    fn native_mode(&self, draft: bool) -> Result<Value, String> {
        let at = |point: Point| json!([point.x_nm, point.y_nm]);
        if self.kind == Kind::Symbol {
            let mut terminal_map = BTreeMap::new();
            let mut terminal_order = Vec::new();
            let mut units = Vec::new();
            let drawings: BTreeMap<_, _> = std::iter::once((self.unit.as_str(), &self.objects))
                .chain(self.other_units.iter().map(|(id, objects)| (id.as_str(), objects)))
                .collect();
            let order: Vec<_> =
                if self.unit_order.is_empty() { drawings.keys().copied().collect() } else { self.unit_order.iter().map(String::as_str).collect() };
            for id in order {
                let objects = drawings.get(id).ok_or("Missing ordered symbol unit.")?;
                let mut pins = Vec::new();
                let mut drawing = Vec::new();
                for object in objects.values() {
                    drawing.extend(match object {
                        Primitive::Pin { number, name, electrical_type, alternates, internal_pull, pull_resistance_range, at: point, appearance } => {
                            let mut terminal = json!({"id":number,"electrical_type":electrical_type});
                            if let Some(name) = name {
                                terminal["name"] = json!(name);
                            }
                            if !alternates.is_empty() {
                                terminal["alternates"] = json!(alternates);
                            }
                            if let Some(pull) = internal_pull {
                                terminal["internal_pull"] = json!(pull);
                            }
                            if let Some(range) = pull_resistance_range {
                                terminal["pull_resistance_range"] = json!(range);
                            }
                            if let Some(previous) = terminal_map.insert(number.clone(), terminal.clone()) {
                                if previous != terminal {
                                    return Err("Shared terminal metadata must agree across units.".into());
                                }
                            } else {
                                terminal_order.push(number.clone());
                            }
                            let mut pin = json!({"terminal":number,"at_nm":at(*point)});
                            if let Some(appearance) = appearance {
                                pin["appearance"] = serde_json::to_value(appearance).map_err(|e| e.to_string())?;
                            }
                            pins.push(pin);
                            None
                        }
                        Primitive::Graphic { graphic } => Some(json!({"type":"graphic","graphic":graphic})),
                        Primitive::Line { from, to } => Some(json!({"type":"line","from_nm":at(*from),"to_nm":at(*to)})),
                        Primitive::Rectangle { min, max } => Some(json!({"type":"rect","min_nm":at(*min),"max_nm":at(*max)})),
                        Primitive::Circle { center, radius_nm } => Some(json!({"type":"circle","center_nm":at(*center),"radius_nm":radius_nm})),
                        Primitive::Text { at: point, text, align } => Some(json!({"type":"text","at_nm":at(*point),"text":text,"align":align})),
                        Primitive::Polyline { points } => {
                            Some(json!({"type":"polyline","points_nm":points.iter().map(|point|at(*point)).collect::<Vec<_>>()}))
                        }
                        _ => return Err("A symbol cannot contain footprint primitives.".into()),
                    });
                }
                units.push(json!({"id":id,"drawing":drawing,"pins":pins}));
            }
            let terminals: Vec<_> = terminal_order.iter().map(|id| &terminal_map[id]).collect();
            let format = match self.format.as_str() {
                SIMULATION_SYMBOL_FORMAT => library::SYMBOL_FORMAT_V10,
                SEMICONDUCTOR_SYMBOL_FORMAT => library::SYMBOL_FORMAT_V11,
                SOURCED_SYMBOL_FORMAT => library::SYMBOL_FORMAT_V9,
                SWAP_GROUP_FORMAT => library::SWAP_GROUP_FORMAT,
                WIDE_SYMBOL_FORMAT => library::SYMBOL_FORMAT_V8,
                SHARED_CONTACT_FORMAT => library::SYMBOL_FORMAT_V7,
                EXACT_SYMBOL_FORMAT => library::SYMBOL_FORMAT_V6,
                _ => library::SYMBOL_FORMAT_V5,
            };
            let mut value = json!({"format":format,"library":self.library,"id":self.id,"revision":self.revision,"name":self.name,
                "reference_prefix":self.reference_prefix,"default_value":self.default_value,"terminals":terminals,"units":units});
            if let Some(behavior) = &self.behavior {
                value["behavior"] = json!(behavior);
            }
            if let Some(defaults) = &self.defaults {
                value["defaults"] = json!(defaults);
            }
            if let Some(category) = &self.category {
                value["category"] = json!(category);
            }
            if let Some(source) = &self.original_source {
                value["source"] = json!(source);
            }
            if let Some(binding) = &self.simulation {
                value["simulation"] = json!(binding);
            }
            if !self.swap_groups.is_empty() {
                value["swap_groups"] = json!(self.swap_groups);
            }
            if draft {
                library::read_saved_draft(value.clone())?;
            } else {
                library::read_saved_copy(value.clone())?;
            }
            Ok(value)
        } else {
            let mut pads = Vec::new();
            let mut non_plated_holes = Vec::new();
            let mut artwork = Vec::new();
            let mut graphics = Vec::new();
            let mut silkscreen = Vec::new();
            for object in self.objects.values() {
                match object {
                    Primitive::Artwork { artwork: a } => artwork.push(a.clone()),
                    Primitive::Pad { pad } => pads.push(pad.clone()),
                    Primitive::NonPlatedHole { hole } => non_plated_holes.push(hole.clone()),
                    Primitive::Outline { graphic } => graphics.push(graphic.clone()),
                    Primitive::Silkscreen { path } => silkscreen.push(path.clone()),
                    _ => return Err("A footprint cannot contain schematic primitives.".into()),
                }
            }
            // Upgrade any legacy opposite-face land into a per-layer pad stack before writing
            // format 22 to 26; an invalid pad carrying both representations stays untouched for validation.
            for pad in &mut pads {
                pad.adopt_legacy_stack();
            }
            let definition = footprint::FootprintDefinition {
                // Every footprint the editor writes is a new revision in the current format, including
                // a fork of a footprint saved in an earlier one: format 23 when it has filled
                // artwork, format 24 when a rule area allows pad nets, format 25 when a hole has a
                // tolerance or press-fit, format 26 for castellated pads, otherwise format 22. Existing files keep their format.
                format: footprint::write_format(&pads, &non_plated_holes, &artwork, &self.rule_areas).into(),
                library: self.library.clone(),
                id: self.id.clone(),
                revision: self.revision,
                name: self.name.clone(),
                license: self.license.clone(),
                source: footprint::Source { kind: "native-editor".into(), reference: self.source.clone(), locator: self.id.clone() },
                pads,
                non_plated_holes,
                mechanical_slots: self.mechanical_slots.clone(),
                net_ties: self.net_ties.clone(),
                jumper_groups: self.jumper_groups.clone(),
                rule_areas: self.rule_areas.clone(),
                assets: self.assets.clone(),
                imported_body_models: self.imported_body_models.clone(),
                reference_images: self.reference_images.clone(),
                user_layers: self.user_layers.clone(),
                layer_artwork: self.layer_artwork.clone(),
                fields: self.fields.clone(),
                process: self.process,
                outline_cutouts: self.outline_cutouts.clone(),
                outline_segments: self.outline_segments.clone(),
                graphics,
                artwork,
                silkscreen,
                reference: self.reference_font.clone(),
                reference_offset: self.reference_offset,
                orientation: None,
                assembly_label: self.assembly_label,
                courtyard_required: self.courtyard_required,
            };
            if draft {
                definition.validate_draft()?;
            } else {
                definition.validate()?;
            }
            serde_json::to_value(definition).map_err(|e| e.to_string())
        }
    }

    /// Maximum primitives permitted in each drawing for this document kind and format.
    pub(super) fn max_objects(&self) -> usize {
        match self.kind {
            Kind::Symbol
                if matches!(
                    self.format.as_str(),
                    EXACT_SYMBOL_FORMAT
                        | SHARED_CONTACT_FORMAT
                        | WIDE_SYMBOL_FORMAT
                        | SOURCED_SYMBOL_FORMAT
                        | SIMULATION_SYMBOL_FORMAT
                        | SEMICONDUCTOR_SYMBOL_FORMAT
                        | SWAP_GROUP_FORMAT
                ) =>
            {
                MAX_EXACT_SYMBOL_OBJECTS
            }
            Kind::Symbol => MAX_SYMBOL_OBJECTS,
            Kind::Footprint => MAX_FOOTPRINT_OBJECTS,
        }
    }

    /// Count pad primitives in this footprint item.
    pub(super) fn pad_count(&self) -> usize {
        self.objects.values().filter(|p| matches!(p, Primitive::Pad { .. })).count()
    }

    /// Count distinct logical terminal numbers across the active unit and all inactive units.
    pub(super) fn distinct_terminal_count(&self) -> usize {
        self.objects
            .values()
            .chain(self.other_units.values().flat_map(BTreeMap::values))
            .filter_map(|p| match p {
                Primitive::Pin { number, .. } => Some(number.as_str()),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }

    /// The object limit of the widest format an edit can move this draft to: the exact-symbol
    /// limit for a symbol draft that [`Self::promote_symbol_format`] can widen, otherwise
    /// [`Self::max_objects`]. Batch preflights use it so final validation picks the format.
    pub(super) fn reachable_max_objects(&self) -> usize {
        match (self.kind, self.format.as_str()) {
            (Kind::Symbol, FORMAT | MULTI_UNIT_FORMAT | PIN_FUNCTION_FORMAT) => MAX_EXACT_SYMBOL_OBJECTS,
            _ => self.max_objects(),
        }
    }
    /// Bound the editor envelope as well as the derived native geometry and electrical metadata.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(origin) = &self.forked_footprint {
            if self.kind != Kind::Footprint {
                return Err("Only a footprint draft can carry a footprint fork origin.".into());
            }
            origin.validate()?;
        }
        if let Some(origin) = &self.forked_symbol {
            if self.kind != Kind::Symbol {
                return Err("Only a symbol draft can carry a symbol fork origin.".into());
            }
            origin.validate()?;
        }
        let all_objects: Vec<_> = self.objects.iter().chain(self.other_units.values().flat_map(|objects| objects.iter())).collect();
        let unique: std::collections::BTreeSet<_> = all_objects.iter().map(|(id, _)| *id).collect();
        let limit = self.max_objects();
        let grouped = self.format == SWAP_GROUP_FORMAT;
        if !matches!(
            self.format.as_str(),
            FORMAT
                | MULTI_UNIT_FORMAT
                | NPTH_FORMAT
                | SLOT_FORMAT
                | PIN_FUNCTION_FORMAT
                | EXACT_SYMBOL_FORMAT
                | SHARED_CONTACT_FORMAT
                | WIDE_SYMBOL_FORMAT
                | PADSTACK_ITEM_FORMAT
                | USER_ARTWORK_ITEM_FORMAT
                | SIMULATION_SYMBOL_FORMAT
                | SEMICONDUCTOR_SYMBOL_FORMAT
                | SWAP_GROUP_FORMAT
                | WINDOWED_PASTE_ITEM_FORMAT
                | SOURCED_SYMBOL_FORMAT
                | COURTYARD_HEIGHT_ITEM_FORMAT
                | FILLED_SILK_ITEM_FORMAT
                | PAD_NET_AREA_ITEM_FORMAT
                | FINISHED_HOLE_ITEM_FORMAT
                | CASTELLATED_ITEM_FORMAT
        ) || grouped == self.swap_groups.is_empty()
            || (grouped && self.kind != Kind::Symbol)
            || (self.kind == Kind::Footprint && self.format != self.footprint_format())
            || (self.kind == Kind::Symbol
                && self.original_source.is_some()
                && !matches!(
                    self.format.as_str(),
                    SOURCED_SYMBOL_FORMAT | SIMULATION_SYMBOL_FORMAT | SEMICONDUCTOR_SYMBOL_FORMAT | SWAP_GROUP_FORMAT
                ))
            || (self.simulation.is_some()
                && (self.kind != Kind::Symbol
                    || !matches!(self.format.as_str(), SIMULATION_SYMBOL_FORMAT | SEMICONDUCTOR_SYMBOL_FORMAT | SWAP_GROUP_FORMAT)))
            || (self.kind == Kind::Symbol
                && matches!(
                    self.format.as_str(),
                    NPTH_FORMAT
                        | SLOT_FORMAT
                        | PADSTACK_ITEM_FORMAT
                        | USER_ARTWORK_ITEM_FORMAT
                        | WINDOWED_PASTE_ITEM_FORMAT
                        | COURTYARD_HEIGHT_ITEM_FORMAT
                        | FILLED_SILK_ITEM_FORMAT
                        | PAD_NET_AREA_ITEM_FORMAT
                        | FINISHED_HOLE_ITEM_FORMAT
                        | CASTELLATED_ITEM_FORMAT
                ))
            || (self.kind != Kind::Footprint
                && (!self.user_layers.is_empty()
                    || !self.layer_artwork.is_empty()
                    || !self.fields.is_empty()
                    || self.process.is_some()
                    || !self.outline_cutouts.is_empty()
                    || !self.outline_segments.is_empty()
                    || !self.mechanical_slots.is_empty()
                    || !self.net_ties.is_empty()
                    || !self.jumper_groups.is_empty()
                    || !self.rule_areas.is_empty()
                    || !self.assets.is_empty()
                    || !self.imported_body_models.is_empty()
                    || !self.reference_images.is_empty()))
            || (self.kind == Kind::Symbol && self.assembly_label.is_some())
            || self.assembly_label.is_some_and(|label| label.validate().is_err())
            || (!matches!(
                self.format.as_str(),
                PIN_FUNCTION_FORMAT
                    | EXACT_SYMBOL_FORMAT
                    | SHARED_CONTACT_FORMAT
                    | WIDE_SYMBOL_FORMAT
                    | SOURCED_SYMBOL_FORMAT
                    | SIMULATION_SYMBOL_FORMAT
                    | SEMICONDUCTOR_SYMBOL_FORMAT
                    | SWAP_GROUP_FORMAT
            ) && self.has_alternate_functions())
            || (!self.other_units.is_empty() && (self.format == FORMAT || self.kind != Kind::Symbol))
            || (!self.unit_order.is_empty()
                && (self.unit_order.len() != self.other_units.len() + 1
                    || self.unit_order.iter().collect::<std::collections::BTreeSet<_>>()
                        != std::iter::once(&self.unit).chain(self.other_units.keys()).collect()))
            || self.other_units.contains_key(&self.unit)
            || self.other_units.len() >= 32
            || unique.len() != all_objects.len()
            || all_objects.iter().any(|(id, _)| **id == 0 || **id > self.allocation.object)
            || self.objects.contains_key(&0)
            || self.objects.keys().any(|id| *id > self.allocation.object)
            || self.revision > self.allocation.revision
            || self.source.len() > if self.kind == Kind::Footprint { 2048 } else { 1024 }
            || self.license.trim().is_empty()
            || self.license.len() > 128
            || self.original_source.as_ref().is_some_and(|source| serde_json::to_vec(source).map_or(true, |bytes| bytes.len() > 16_384))
            || self.reference_prefix.len() > 4
            || self.default_value.len() > 256
            || self.unit.len() > 64
            || (self.kind == Kind::Symbol && (self.reference_offset.is_some() || self.courtyard_required))
        {
            return Err("Invalid or oversized native library item.".into());
        }
        match self.kind {
            Kind::Footprint => crate::limits::check("pads", footprint::MAX_PADS, self.pad_count())?,
            Kind::Symbol => crate::limits::check("terminals", library::MAX_TERMINALS, self.distinct_terminal_count())?,
        }
        if self.other_units.values().any(|objects| objects.len() > limit)
            || self.objects.len() > limit
            || serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?.len() >= MAX_BYTES
        {
            return Err("Invalid or oversized native library item.".into());
        }
        self.native_mode(true)?;
        Ok(())
    }

    /// Move a symbol draft that its current format refused to the smallest wider format that
    /// accepts it, such as format 6 for a pin off the 1.27 mm grid or beyond 12.7 mm and format 8
    /// for geometry beyond 100 mm. `error` is the current format's refusal.
    ///
    /// Promotion widens reach and the object limit, never adds shared contacts: a draft moved to
    /// format 8 (which includes format 7's shared contacts) from format 5 or 6 is marked to keep
    /// refusing coincident pins (see [`Self::check_promoted_contacts`]). A format-7 draft moves
    /// to format 8 with its shared contacts. Footprints, drafts already in format 8 or 9 and
    /// drafts no wider format accepts keep their format and return the refusal of the widest
    /// format tried, such as the 500 mm limit.
    fn promote_symbol_format(&mut self, error: String) -> Result<(), String> {
        let wider: &[&str] = match (self.kind, self.format.as_str()) {
            (Kind::Symbol, FORMAT | MULTI_UNIT_FORMAT | PIN_FUNCTION_FORMAT) => &[EXACT_SYMBOL_FORMAT, WIDE_SYMBOL_FORMAT],
            (Kind::Symbol, EXACT_SYMBOL_FORMAT | SHARED_CONTACT_FORMAT) => &[WIDE_SYMBOL_FORMAT],
            _ => return Err(error),
        };
        let shared_contacts = self.format == SHARED_CONTACT_FORMAT;
        let original = self.format.clone();
        let mut refusal = error;
        for format in wider {
            self.format = (*format).into();
            match self.validate() {
                Ok(()) => {
                    self.refuses_shared_contacts |= !shared_contacts && *format == WIDE_SYMBOL_FORMAT;
                    return Ok(());
                }
                Err(next) => refusal = next,
            }
        }
        self.format = original;
        Err(refusal)
    }

    /// Refuse coincident pins in a draft that promotion moved to format 8 from a format without
    /// shared contacts; other drafts follow their format's validation.
    fn check_promoted_contacts(&self) -> Result<(), String> {
        match self.refuses_shared_contacts.then(|| self.shared_pin_position()).flatten() {
            Some(number) => Err(format!("pin {number} shares a position with another pin")),
            None => Ok(()),
        }
    }

    /// The number of the first pin that shares its position with another pin in the same unit.
    fn shared_pin_position(&self) -> Option<String> {
        std::iter::once(&self.objects).chain(self.other_units.values()).find_map(|objects| {
            let mut positions = std::collections::BTreeSet::new();
            objects.values().find_map(|object| match object {
                Primitive::Pin { number, at, .. } if !positions.insert((at.x_nm, at.y_nm)) => Some(number.clone()),
                _ => None,
            })
        })
    }

    /// Decode a bounded editor document before opening it; no project or source file is changed.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Library item exceeds the 1 MiB limit.".into());
        }
        let scope = footprint::HeightKeyScope::enter();
        let raw: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if let Some(swap_groups) = raw.get("swap_groups") {
            crate::library::validate_swap_groups_json(swap_groups)?;
        }
        let mut item: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        // Formats that keep courtyard heights; earlier ones do not know the keys at all.
        let heights =
            [COURTYARD_HEIGHT_ITEM_FORMAT, FILLED_SILK_ITEM_FORMAT, PAD_NET_AREA_ITEM_FORMAT, FINISHED_HOLE_ITEM_FORMAT, CASTELLATED_ITEM_FORMAT]
                .contains(&item.format.as_str());
        if scope.saw_null() && (item.kind != Kind::Footprint || !heights) {
            return Err("Invalid or oversized native library item.".into());
        }
        // Prototype simulation drafts occupied /13 and /14. Their binding distinguishes
        // them from /13 footprint drafts and the published /14 primitive symbol envelope.
        if item.kind == Kind::Symbol
            && let Some(binding) = &item.simulation
        {
            match (item.format.as_str(), binding.model.semiconductor().is_some()) {
                (COURTYARD_HEIGHT_ITEM_FORMAT, false) => item.format = SIMULATION_SYMBOL_FORMAT.into(),
                (SIMULATION_SYMBOL_FORMAT, true) => item.format = SEMICONDUCTOR_SYMBOL_FORMAT.into(),
                _ => {}
            }
        }
        if item.unit_order.is_empty() && !item.other_units.is_empty() {
            item.unit_order = std::iter::once(item.unit.clone()).chain(item.other_units.keys().cloned()).collect();
            item.unit_order.sort();
        }
        item.validate()?;
        Ok(item)
    }

    /// Decode a library item file a person chose to open. Failures say what kind of file was
    /// chosen and how to continue (#615); [`Self::decode`] keeps the decoder's own text for
    /// MCP and other callers that pass item data rather than a file.
    pub fn decode_file(bytes: &[u8]) -> Result<Self, String> {
        Self::decode(bytes).map_err(|error| not_an_item(bytes, &error))
    }

    /// Whether the two differ at most in their allocation counters, which Undo keeps counting.
    fn same_content(&self, other: &Self) -> bool {
        if self.allocation == other.allocation {
            return self == other;
        }
        Self { allocation: other.allocation, ..self.clone() } == *other
    }

    /// Encode deterministic bytes with stable object IDs and recorded provenance.
    ///
    /// Project-local symbol fork origins stay on the in-memory draft for live/MCP preview and
    /// apply and are omitted from standalone saved library-item files: reopening a file never
    /// recreates a project apply target, and omitting the field keeps saved drafts readable by
    /// older editors under their existing `pcbcraft-library-item/*` format tags.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        if self.license == "Not recorded" {
            return Err("Record the source license before saving this library item.".into());
        }
        let standalone = self.forked_symbol.is_some().then(|| Self { forked_symbol: None, ..self.clone() });
        let mut bytes = serde_json::to_vec_pretty(standalone.as_ref().unwrap_or(self)).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        if bytes.len() > MAX_BYTES {
            return Err("Formatted library item exceeds the 1 MiB limit.".into());
        }
        Ok(bytes)
    }

    /// Refuse project-owned payload references at a boundary that writes only a definition.
    fn require_standalone_assets(&self) -> Result<(), String> {
        if self.assets.iter().any(|asset| asset.storage == crate::board::footprint_assets::Storage::Packaged) {
            return Err("Standalone library definitions cannot carry packaged footprint assets. Keep them in the project archive.".into());
        }
        Ok(())
    }

    /// Export a new standalone native definition. Editor identities, primitive IDs and
    /// symbol provenance remain in the editable item; export never confirms an editor save.
    /// Packaged assets require a project archive with their payloads.
    pub fn export_native(&self) -> Result<Value, String> {
        self.encode()?;
        self.require_standalone_assets()?;
        let mut value = self.native()?;
        if self.kind == Kind::Symbol {
            value.as_object_mut().ok_or("Invalid native symbol.")?.remove("library");
        }
        Ok(value)
    }

    /// Export a native symbol definition for pinning inside a project, retaining structural
    /// validation without requiring a standalone publication license.
    /// Standalone external exports still go through [`Self::export_native`].
    pub(crate) fn export_project_symbol(&self) -> Result<Value, String> {
        if self.kind != Kind::Symbol {
            return Err("This document is a footprint.".into());
        }
        self.validate()?;
        let mut value = self.native()?;
        value.as_object_mut().ok_or("Invalid native symbol.")?.remove("library");
        Ok(value)
    }

    /// Export a native footprint definition for pinning inside a project, retaining packaged
    /// footprint assets only when their content-addressed payloads exist in `payloads`.
    /// Standalone external exports still go through [`Self::export_native`].
    pub(crate) fn export_project_footprint(&self, payloads: &crate::persistence::assets::Payloads) -> Result<footprint::FootprintDefinition, String> {
        self.encode()?;
        let definition = self.footprint()?;
        crate::persistence::assets::check_references(&definition, payloads)?;
        Ok(definition)
    }
}

/// One definition's history has monotonic runtime revisions and allocation counters outside undo.
#[derive(Debug)]
pub struct Session {
    item: Arc<Item>,
    saved: Option<Arc<Item>>,
    /// What an editor created on its own when it was opened, see [`Self::starter`].
    starter: Option<Arc<Item>>,
    undo: Vec<Arc<Item>>,
    redo: Vec<Arc<Item>>,
    revision: u64,
    next_id: u64,
    next_content_revision: u32,
    published: Option<publishing::Address>,
    publication_saved: Option<Arc<Item>>,
    published_symbol: Option<Arc<SymbolDefinition>>,
}

impl Session {
    /// Start a validated document; a successfully imported file can begin in a saved state.
    pub fn new(item: Item, saved: bool) -> Result<Self, String> {
        item.validate()?;
        let next_id = item.allocation.object.checked_add(1).ok_or("Primitive ID limit reached.")?;
        let next_content_revision = item.allocation.revision.checked_add(1).ok_or("Content revision limit reached.")?;
        let item = Arc::new(item);
        Ok(Self {
            saved: saved.then(|| item.clone()),
            starter: None,
            item,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            next_id,
            next_content_revision,
            published: None,
            publication_saved: None,
            published_symbol: None,
        })
    }
    /// Start the document that an editor shows when nothing is open yet. Nobody made it, so it
    /// isn't dirty until an edit changes it, and Undo back to it leaves nothing to save. It has
    /// no saved content either: `inspect` gives no saved revision, and saving works as for any new
    /// item.
    pub fn starter(item: Item) -> Result<Self, String> {
        let mut session = Self::new(item, false)?;
        session.starter = Some(session.item.clone());
        Ok(session)
    }
    /// Retain immutable data for rendering or an in-flight save.
    pub fn snapshot(&self) -> Arc<Item> {
        self.item.clone()
    }
    /// Runtime authority advances for edits, undo and redo, and never rewinds with history.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Whether this is a [`Self::starter`] that was never saved and holds what it started with, so
    /// closing it loses nothing.
    pub fn untouched(&self) -> bool {
        self.saved.is_none() && self.starter.as_ref().is_some_and(|starter| self.item.same_content(starter))
    }
    /// A download or an older save cannot clear newer unsaved changes. A [`Self::starter`] that was
    /// never saved is clean while its content is what it started with.
    pub fn dirty(&self) -> bool {
        self.saved.as_ref().map_or_else(|| !self.untouched(), |saved| saved != &self.item)
    }
    /// Whether an authored transaction can be undone without restoring project history.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    /// Whether an undone library transaction can be replayed.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// Adopt exactly the snapshot reported by a successful durable write.
    pub fn mark_saved(&mut self, snapshot: Arc<Item>) {
        self.saved = Some(snapshot);
    }

    /// Validate and preview one transaction without mutating data, revision, history or allocation counters.
    pub fn preview(&self, expected_revision: u64, action: Action) -> Result<ChangeRecord, String> {
        self.plan(expected_revision, action, true).map(|(_, record)| record)
    }

    /// Apply one transaction and return its readable change record.
    /// Rejections preserve data, history and allocation counters.
    pub fn execute_change(&mut self, expected_revision: u64, action: Action) -> Result<ChangeRecord, String> {
        let (planned, record) = self.plan(expected_revision, action, false)?;
        match planned {
            Planned::NoChange => return Ok(record),
            Planned::Undo(previous, revision) => {
                self.undo.pop();
                self.redo.push(std::mem::replace(&mut self.item, previous));
                self.revision = revision;
            }
            Planned::Redo(next, revision) => {
                self.redo.pop();
                self.undo.push(std::mem::replace(&mut self.item, next));
                self.revision = revision;
            }
            Planned::Edit { next, next_id, next_content_revision, revision } => {
                self.undo.push(std::mem::replace(&mut self.item, next));
                self.redo.clear();
                if self.undo.len() > HISTORY {
                    self.undo.remove(0);
                }
                self.next_id = next_id;
                self.next_content_revision = next_content_revision;
                self.revision = revision;
            }
        }
        Ok(record)
    }

    /// Apply one transaction. Rejections preserve data, history and allocation counters.
    pub fn execute(&mut self, expected_revision: u64, action: Action) -> Result<u64, String> {
        self.execute_change(expected_revision, action).map(|record| record.after_revision)
    }

    /// Validate a candidate transaction against the current snapshot and build its change record.
    fn plan(&self, expected_revision: u64, action: Action, dry_run: bool) -> Result<(Planned, ChangeRecord), String> {
        if expected_revision != self.revision {
            return Err("Library document changed; inspect it before editing.".into());
        }
        let operation = action_name(&action).to_owned();
        let revision = self.revision.checked_add(1).ok_or("Runtime revision limit reached.")?;
        let allocation = Allocation { object: self.next_id - 1, revision: self.next_content_revision - 1 };
        let before_count = self.item.objects.len();
        match action {
            Action::Undo => {
                let previous = restored(self.undo.last().ok_or("Nothing to undo.")?, allocation)?;
                let after_count = previous.objects.len();
                let record = ChangeRecord {
                    operation,
                    dry_run,
                    changed: true,
                    summary: format!("Undo to revision {revision}: {before_count} -> {after_count} primitives."),
                    before_revision: self.revision,
                    after_revision: revision,
                    before_object_count: before_count,
                    after_object_count: after_count,
                    added_pads: Vec::new(),
                    renamed_pads: Vec::new(),
                };
                Ok((Planned::Undo(previous, revision), record))
            }
            Action::Redo => {
                let next = restored(self.redo.last().ok_or("Nothing to redo.")?, allocation)?;
                let after_count = next.objects.len();
                let record = ChangeRecord {
                    operation,
                    dry_run,
                    changed: true,
                    summary: format!("Redo to revision {revision}: {before_count} -> {after_count} primitives."),
                    before_revision: self.revision,
                    after_revision: revision,
                    before_object_count: before_count,
                    after_object_count: after_count,
                    added_pads: Vec::new(),
                    renamed_pads: Vec::new(),
                };
                Ok((Planned::Redo(next, revision), record))
            }
            action => {
                let mut next = (*self.item).clone();
                let mut cursor = self.next_id;
                let mut ball_grid_spec: Option<(u16, u16)> = None;
                match action {
                    Action::SelectUnit { unit } => {
                        if !next.show_unit(&unit) {
                            return Err("Unknown symbol unit.".into());
                        }
                    }
                    Action::AddUnit { unit } => {
                        if next.kind != Kind::Symbol || !footprint::valid_id(&unit) || unit == next.unit || next.other_units.contains_key(&unit) {
                            return Err("A new symbol unit needs an unused portable identity.".into());
                        }
                        if !matches!(
                            next.format.as_str(),
                            PIN_FUNCTION_FORMAT
                                | EXACT_SYMBOL_FORMAT
                                | SHARED_CONTACT_FORMAT
                                | WIDE_SYMBOL_FORMAT
                                | SOURCED_SYMBOL_FORMAT
                                | SIMULATION_SYMBOL_FORMAT
                                | SEMICONDUCTOR_SYMBOL_FORMAT
                                | SWAP_GROUP_FORMAT
                        ) {
                            next.format = MULTI_UNIT_FORMAT.into();
                        }
                        if next.unit_order.is_empty() {
                            next.unit_order.push(next.unit.clone());
                        }
                        next.unit_order.push(unit.clone());
                        next.other_units.insert(std::mem::replace(&mut next.unit, unit), std::mem::take(&mut next.objects));
                    }
                    Action::Insert { primitive } => {
                        next.objects.insert(cursor, primitive);
                        cursor = cursor.checked_add(1).ok_or("Primitive ID limit reached.")?;
                    }
                    Action::Replace { object, primitive } => {
                        let slot = next.objects.get_mut(&object).ok_or("Unknown primitive ID.")?;
                        *slot = primitive;
                    }
                    Action::ReplaceMany { primitives } => {
                        let limit = next.max_objects();
                        if primitives.is_empty() || primitives.len() > limit || primitives.keys().any(|id| !next.objects.contains_key(id)) {
                            return Err("Unknown or empty primitive replacement batch.".into());
                        }
                        next.objects.extend(primitives);
                    }
                    Action::ResizeRectangle { object, min, max, shape_only } => {
                        let changes = rectangle_resize::plan(&next, object, min, max, shape_only)?;
                        next.objects.extend(changes);
                    }
                    Action::EditPins { changes } => pin_edit::apply(&mut next, changes, &mut cursor)?,
                    Action::RemapPins { pins } => remap::apply(&mut next, &pins)?,
                    Action::GenerateFromPinTable { pins } => generate_units(&mut next, &pins, &mut cursor)?,
                    Action::Delete { objects } => {
                        if objects.is_empty() {
                            return Err("Choose at least one primitive.".into());
                        }
                        for id in objects {
                            if next.objects.remove(&id).is_none() {
                                return Err("Unknown or duplicate primitive ID.".into());
                            }
                        }
                    }
                    Action::Transform { objects, transform } => {
                        let originals = operations::selected(&next, &objects)?;
                        for (id, primitive) in objects.into_iter().zip(originals) {
                            next.objects.insert(id, primitive.transformed(transform)?);
                        }
                    }
                    Action::SetOrigin { at } => next.set_origin(at)?,
                    Action::Duplicate { objects, offset } => {
                        let originals = operations::selected(&next, &objects)?;
                        operations::paste(&mut next, &originals, offset, &mut cursor)?;
                    }
                    Action::Paste { primitives, offset } => operations::paste(&mut next, &primitives, offset, &mut cursor)?,
                    Action::Array { objects, columns, rows, column_step, row_step, numbering } => {
                        if let Some(ArrayNumbering::BallGrid { skip_jedec }) = numbering {
                            operations::ball_grid_array(
                                &mut next,
                                &objects,
                                operations::BallGridSpec { columns, rows, column_step, row_step, skip_jedec },
                                &mut cursor,
                            )?;
                            ball_grid_spec = Some((rows, columns));
                        } else {
                            let originals = operations::selected(&next, &objects)?;
                            let limit = next.reachable_max_objects();
                            // A u16 grid fits in u32, but repeating a selection can exceed it on wasm32.
                            let count = u64::from(columns) * u64::from(rows);
                            if columns == 0 || rows == 0 {
                                return Err(format!("Array exceeds the definition's {limit} primitive limit."));
                            }
                            match next.kind {
                                Kind::Footprint => {
                                    let pad_originals = originals.iter().filter(|p| matches!(p, Primitive::Pad { .. })).count();
                                    if pad_originals > 0 {
                                        let attempted_pads = next.pad_count() as u64 + (count - 1) * pad_originals as u64;
                                        crate::limits::check_declared("pads", footprint::MAX_PADS, attempted_pads)?;
                                    }
                                }
                                Kind::Symbol => {
                                    let pin_originals = originals.iter().filter(|p| matches!(p, Primitive::Pin { .. })).count();
                                    if pin_originals > 0 {
                                        let attempted_terminals = next.distinct_terminal_count() as u64 + (count - 1) * pin_originals as u64;
                                        crate::limits::check_declared("terminals", library::MAX_TERMINALS, attempted_terminals)?;
                                    }
                                }
                            }
                            if count > limit as u64 || next.objects.len() as u64 + (count - 1) * originals.len() as u64 > limit as u64 {
                                return Err(format!("Array exceeds the definition's {limit} primitive limit."));
                            }
                            for row in 0..rows {
                                for column in 0..columns {
                                    if row == 0 && column == 0 {
                                        continue;
                                    }
                                    let axis = |a: i64, b: i64| {
                                        i64::try_from(i128::from(a) * i128::from(column) + i128::from(b) * i128::from(row))
                                            .map_err(|_| "Array offset overflow.")
                                    };
                                    let offset = Point { x_nm: axis(column_step.x_nm, row_step.x_nm)?, y_nm: axis(column_step.y_nm, row_step.y_nm)? };
                                    operations::paste(&mut next, &originals, offset, &mut cursor)?;
                                }
                            }
                        }
                    }
                    Action::CircularArray { objects, circle } => circular_array::apply(&mut next, &objects, circle, &mut cursor)?,
                    Action::SetSimulationParameters { parameters } => {
                        let binding = next
                            .simulation
                            .as_mut()
                            .filter(|binding| binding.model.semiconductor().is_some())
                            .ok_or("This symbol has no semiconductor model.")?;
                        library::validate_simulation_parameters(&parameters)?;
                        binding.parameters = parameters;
                    }
                    Action::Metadata {
                        name,
                        license,
                        source,
                        reference_prefix,
                        default_value,
                        symbol_settings,
                        footprint_reference,
                        courtyard_required,
                        assembly_label,
                    } => {
                        next.name = name;
                        next.license = license;
                        next.source = source;
                        next.reference_prefix = reference_prefix;
                        next.default_value = default_value;
                        if let Some(settings) = symbol_settings {
                            if next.kind != Kind::Symbol {
                                return Err("Symbol settings require a symbol document.".into());
                            }
                            next.behavior = settings.behavior;
                            next.defaults = settings.defaults;
                            if let Some(category) = settings.category {
                                next.category = category;
                            }
                            if let Some(source) = settings.source {
                                if source.is_some()
                                    && !matches!(next.format.as_str(), SIMULATION_SYMBOL_FORMAT | SEMICONDUCTOR_SYMBOL_FORMAT | SWAP_GROUP_FORMAT)
                                {
                                    next.format = SOURCED_SYMBOL_FORMAT.into();
                                }
                                next.original_source = source;
                            }
                        }
                        if let Some(settings) = footprint_reference {
                            if next.kind != Kind::Footprint {
                                return Err("Reference settings require a footprint document.".into());
                            }
                            if settings.enabled {
                                next.reference_font.get_or_insert_with(|| "pcbcraft-technical-1".into());
                                next.reference_offset = (settings.offset != crate::board::DEFAULT_REFERENCE_OFFSET).then_some(settings.offset);
                            } else {
                                next.reference_font = None;
                                next.reference_offset = None;
                            }
                        }
                        if let Some(required) = courtyard_required {
                            if next.kind != Kind::Footprint {
                                return Err("A courtyard requirement needs a footprint document.".into());
                            }
                            next.courtyard_required = required;
                        }
                        if let Some(label) = assembly_label.map(|label| *label) {
                            if next.kind != Kind::Footprint && label.is_some() {
                                return Err("Assembly label settings require a footprint document.".into());
                            }
                            // Empty settings mean the defaults, which are stored by omission.
                            next.assembly_label = label.filter(|label| *label != footprint::AssemblyLabel::default());
                            if let Some(label) = &next.assembly_label {
                                label.validate()?;
                            }
                        }
                    }
                    Action::SetUserArtwork { user_layers, layer_artwork } => {
                        if next.kind != Kind::Footprint {
                            return Err("User artwork requires a footprint document.".into());
                        }
                        next.user_layers = user_layers;
                        next.layer_artwork = layer_artwork;
                    }
                    Action::SetFootprintOutline { outline_cutouts, outline_segments } => {
                        if next.kind != Kind::Footprint {
                            return Err("Board Outline cutouts require a footprint document.".into());
                        }
                        next.outline_cutouts = outline_cutouts;
                        if let Some(segments) = outline_segments {
                            next.outline_segments = segments;
                        }
                    }
                    Action::SetFootprintFields { fields } => {
                        if next.kind != Kind::Footprint {
                            return Err("Named fields require a footprint document.".into());
                        }
                        next.fields = fields;
                    }
                    Action::SetFootprintProcess { process } => {
                        if next.kind != Kind::Footprint {
                            return Err("Pad process settings require a footprint document.".into());
                        }
                        next.process = process;
                    }
                    Action::SetFootprintAssets { assets, imported_body_models, reference_images } => {
                        if next.kind != Kind::Footprint {
                            return Err("Reference assets require a footprint document.".into());
                        }
                        next.assets = assets;
                        next.imported_body_models = imported_body_models;
                        next.reference_images = reference_images;
                    }
                    Action::SetFootprintPadGroups { net_ties, jumper_groups } => {
                        if next.kind != Kind::Footprint {
                            return Err("Pad groups belong to a footprint.".into());
                        }
                        next.net_ties = net_ties;
                        next.jumper_groups = jumper_groups;
                    }
                    Action::SetFootprintRuleAreas { rule_areas } => {
                        if next.kind != Kind::Footprint {
                            return Err("Footprint rule areas require a footprint document.".into());
                        }
                        next.rule_areas = rule_areas;
                    }
                    Action::SetMechanicalSlots { mechanical_slots } => {
                        if next.kind != Kind::Footprint {
                            return Err("Mechanical slots require a footprint document.".into());
                        }
                        next.mechanical_slots = mechanical_slots;
                    }
                    Action::GenerateCourtyard { clearance_nm, source, stroke_nm, replace_existing, discard_height_bands } => {
                        if next.kind != Kind::Footprint {
                            return Err("Courtyard generation is only available for footprint definitions.".into());
                        }
                        let mut primitive = courtyard::generate(&next, clearance_nm, source, stroke_nm)?;
                        if replace_existing {
                            courtyard::apply_replaced_height_bounds(&next, &mut primitive, discard_height_bands)?;
                            next.objects.retain(|_, existing| !courtyard::is_courtyard_primitive(existing));
                        }
                        next.objects.insert(cursor, primitive);
                        cursor = cursor.checked_add(1).ok_or("Primitive ID limit reached.")?;
                    }
                    Action::Undo | Action::Redo => return Err("History operation cannot be nested.".into()),
                }
                if next.kind == Kind::Footprint {
                    next.format = next.footprint_format().into();
                }
                if next == *self.item {
                    let record = ChangeRecord {
                        operation,
                        dry_run,
                        changed: false,
                        summary: "No changes.".into(),
                        before_revision: self.revision,
                        after_revision: self.revision,
                        before_object_count: before_count,
                        after_object_count: before_count,
                        added_pads: Vec::new(),
                        renamed_pads: Vec::new(),
                    };
                    return Ok((Planned::NoChange, record));
                }
                pin_edit::sync_inactive_units(&mut next);
                if !matches!(
                    next.format.as_str(),
                    PIN_FUNCTION_FORMAT
                        | EXACT_SYMBOL_FORMAT
                        | SHARED_CONTACT_FORMAT
                        | WIDE_SYMBOL_FORMAT
                        | SOURCED_SYMBOL_FORMAT
                        | SIMULATION_SYMBOL_FORMAT
                        | SEMICONDUCTOR_SYMBOL_FORMAT
                        | SWAP_GROUP_FORMAT
                ) && next.has_alternate_functions()
                {
                    next.format = PIN_FUNCTION_FORMAT.into();
                }
                next.revision = self.next_content_revision;
                next.allocation = Allocation { object: cursor - 1, revision: self.next_content_revision };
                next.validate().or_else(|error| next.promote_symbol_format(error))?;
                next.check_promoted_contacts()?;
                // Every action that adds courtyard artwork, changes a primitive into courtyard
                // artwork, or changes a courtyard's stroke must satisfy the minimum courtyard
                // stroke; geometry-only edits preserve a stroke that was valid when saved. Any
                // added or changed closed courtyard polyline must also stay a simple polygon.
                // This runs after the bounds check above, so the polygon arithmetic only sees
                // bounded coordinates. Unchanged outlines are not rechecked, so a loaded
                // definition stays editable.
                for (id, primitive) in &next.objects {
                    let previous = self.item.objects.get(id);
                    if previous != Some(primitive) {
                        if let Primitive::Artwork { artwork } = primitive
                            && courtyard::is_courtyard_primitive(primitive)
                        {
                            let preserved_stroke = matches!(
                                previous,
                                Some(prev @ Primitive::Artwork { artwork: prev_art })
                                    if courtyard::is_courtyard_primitive(prev)
                                        && prev_art.graphic.stroke_nm == artwork.graphic.stroke_nm
                            );
                            if !preserved_stroke {
                                courtyard::validate_stroke(artwork.graphic.stroke_nm)?;
                            }
                        }
                        if let Some((points, _)) = courtyard::courtyard_polygon(primitive) {
                            courtyard::validate_polygon(points)?;
                        }
                    }
                }
                let next_content_revision = self.next_content_revision.checked_add(1).ok_or("Content revision limit reached.")?;
                let record = summarize_change(&self.item, &next, operation, dry_run, self.revision, revision, ball_grid_spec);
                Ok((Planned::Edit { next: Arc::new(next), next_id: cursor, next_content_revision, revision }, record))
            }
        }
    }
    /// Report document and primitive identities used by the GUI and live tools.
    pub fn inspect(&self) -> Value {
        json!({"revision":self.revision,"dirty":self.dirty(),"published":self.published,"publication_dirty":self.publication_dirty(),"saved_content_revision":self.saved.as_ref().map(|item|item.revision),"can_undo":!self.undo.is_empty(),"can_redo":!self.redo.is_empty(),"item":self.item.as_ref()})
    }
}

/// Validated state transition ready to commit or discard after a dry-run preview.
enum Planned {
    NoChange,
    Undo(Arc<Item>, u64),
    Redo(Arc<Item>, u64),
    Edit { next: Arc<Item>, next_id: u64, next_content_revision: u32, revision: u64 },
}

/// Stable snake-case operation name matching the serialized [`Action`] tag.
impl Item {
    fn set_origin(&mut self, at: Point) -> Result<(), String> {
        let zero = Point { x_nm: 0, y_nm: 0 };
        if at == zero {
            return Ok(());
        }
        let offset =
            Point { x_nm: at.x_nm.checked_neg().ok_or("X coordinate overflow.")?, y_nm: at.y_nm.checked_neg().ok_or("Y coordinate overflow.")? };
        let transform = crate::library_graphics::Transform { pivot: zero, offset, quarter_turns: 0, mirror_x: false, mirror_y: false };
        for primitive in self.objects.values_mut() {
            *primitive = primitive.transformed(transform)?;
        }
        if self.kind != Kind::Footprint {
            return Ok(());
        }
        if self.reference_font.is_some() {
            self.reference_offset = Some(transform.point(self.reference_offset.unwrap_or(crate::board::DEFAULT_REFERENCE_OFFSET))?);
        }
        // An explicit label position moves with the body; an omitted one keeps following the body centre.
        if let Some(position) = self.assembly_label.as_mut().and_then(|label| label.position.as_mut()) {
            *position = transform.point(*position)?;
        }
        for at in self.outline_cutouts.iter_mut().chain(&mut self.outline_segments).flatten() {
            *at = transform.point(*at)?;
        }
        for area in &mut self.rule_areas {
            for at in area.boundary.iter_mut().chain(area.holes.iter_mut().flatten()) {
                *at = transform.point(*at)?;
            }
        }
        for slot in &mut self.mechanical_slots {
            slot.center = transform.point(slot.center)?;
        }
        for item in &mut self.layer_artwork {
            item.translate(transform)?;
        }
        for at in self.fields.iter_mut().filter_map(|field| field.at.as_mut()) {
            *at = transform.point(*at)?;
        }
        for image in &mut self.reference_images {
            image.center = transform.point(image.center)?;
        }
        for model in &mut self.imported_body_models {
            use crate::library::parts::PointNm;
            let current = model.offset.unwrap_or(PointNm { x_nm: 0, y_nm: 0, z_nm: 0 });
            let moved = transform.point(Point { x_nm: current.x_nm, y_nm: current.y_nm })?;
            model.offset = Some(PointNm { x_nm: moved.x_nm, y_nm: moved.y_nm, ..current });
        }
        Ok(())
    }
}

/// Supply the stable operation identifier recorded in a change result.
/// Return the stable command name used in authoring results and operation logs.
fn action_name(action: &Action) -> &'static str {
    match action {
        Action::SelectUnit { .. } => "select_unit",
        Action::AddUnit { .. } => "add_unit",
        Action::Insert { .. } => "insert",
        Action::Replace { .. } => "replace",
        Action::ReplaceMany { .. } => "replace_many",
        Action::ResizeRectangle { .. } => "resize_rectangle",
        Action::EditPins { .. } => "edit_pins",
        Action::RemapPins { .. } => "remap_pins",
        Action::GenerateFromPinTable { .. } => "generate_from_pin_table",
        Action::Delete { .. } => "delete",
        Action::Transform { .. } => "transform",
        Action::SetOrigin { .. } => "set_origin",
        Action::Duplicate { .. } => "duplicate",
        Action::Paste { .. } => "paste",
        Action::Array { .. } => "array",
        Action::CircularArray { .. } => "circular_array",
        Action::Metadata { .. } => "metadata",
        Action::SetSimulationParameters { .. } => "set_simulation_parameters",
        Action::SetUserArtwork { .. } => "set_user_artwork",
        Action::SetFootprintOutline { .. } => "set_footprint_outline",
        Action::SetFootprintFields { .. } => "set_footprint_fields",
        Action::SetFootprintProcess { .. } => "set_footprint_process",
        Action::SetFootprintAssets { .. } => "set_footprint_assets",
        Action::SetFootprintPadGroups { .. } => "set_footprint_pad_groups",
        Action::SetFootprintRuleAreas { .. } => "set_footprint_rule_areas",
        Action::SetMechanicalSlots { .. } => "set_mechanical_slots",
        Action::GenerateCourtyard { .. } => "generate_courtyard",
        Action::Undo => "undo",
        Action::Redo => "redo",
    }
}

/// Build a readable summary of the pad and primitive differences between `before` and `after`.
fn summarize_change(
    before: &Item,
    after: &Item,
    operation: String,
    dry_run: bool,
    before_revision: u64,
    after_revision: u64,
    ball_grid_spec: Option<(u16, u16)>,
) -> ChangeRecord {
    let mut added_pads = Vec::new();
    let mut renamed: Vec<(String, String)> = Vec::new();
    for (id, primitive) in &after.objects {
        if let Primitive::Pad { pad } = primitive {
            match before.objects.get(id) {
                None => added_pads.push(pad.number.clone()),
                Some(Primitive::Pad { pad: old }) if old.number != pad.number => {
                    renamed.push((old.number.clone(), pad.number.clone()));
                }
                _ => {}
            }
        }
    }
    ball_grid::natural_sort(&mut added_pads);
    renamed.sort_by(|a, b| ball_grid::natural_cmp(&a.1, &b.1));
    let renamed_pads: Vec<String> = renamed.into_iter().map(|(old, new)| format!("{old} -> {new}")).collect();
    let summary = if operation == "circular_array" {
        let span = match (added_pads.first(), added_pads.last()) {
            (Some(first), Some(last)) if first != last => format!(" ({first}..{last})"),
            (Some(only), _) => format!(" ({only})"),
            _ => String::new(),
        };
        format!("Circular array: {} pads added{span}.", added_pads.len())
    } else if let Some((rows, columns)) = ball_grid_spec {
        let mut all_pads: Vec<&str> =
            after.objects.values().filter_map(|p| if let Primitive::Pad { pad } = p { Some(pad.number.as_str()) } else { None }).collect();
        all_pads.sort_by(|a, b| ball_grid::natural_cmp(a, b));
        let span = match (all_pads.first(), all_pads.last()) {
            (Some(first), Some(last)) => format!(" ({first}..{last})"),
            _ => String::new(),
        };
        format!(
            "Ball-grid array {rows}x{columns}: {} pads{span}, {} added, {} renamed.",
            usize::from(rows) * usize::from(columns),
            added_pads.len(),
            renamed_pads.len(),
        )
    } else {
        format!("{operation}: {} -> {} primitives.", before.objects.len(), after.objects.len())
    };
    ChangeRecord {
        operation,
        dry_run,
        changed: true,
        summary,
        before_revision,
        after_revision,
        before_object_count: before.objects.len(),
        after_object_count: after.objects.len(),
        added_pads,
        renamed_pads,
    }
}

/// Reapply non-rewinding allocation records before publishing a history snapshot. A size or
/// schema failure leaves both history stacks and the current document untouched.
fn restored(item: &Arc<Item>, allocation: Allocation) -> Result<Arc<Item>, String> {
    if item.allocation == allocation {
        return Ok(item.clone());
    }
    let mut item = (**item).clone();
    item.allocation = allocation;
    item.validate()?;
    Ok(Arc::new(item))
}

/// Replace a symbol's units with the units laid out from `pins`, in table order. Each unit holds
/// its pins in table order followed by its body rectangle, under fresh primitive IDs from
/// `cursor`; the first unit the table names becomes the default unit. Only the original
/// single-unit editor format needs upgrading when the table produces multiple units.
fn generate_units(item: &mut Item, pins: &[pin_table::PlannedPin], cursor: &mut u64) -> Result<(), String> {
    if item.kind != Kind::Symbol {
        return Err("Symbol generation from a pin table requires a symbol document.".into());
    }
    // The import table does not describe pulls. Retain them by logical terminal ID,
    // including terminals that move between units or were only in an inactive unit.
    let pulls: BTreeMap<_, _> = item
        .objects
        .values()
        .chain(item.other_units.values().flat_map(BTreeMap::values))
        .filter_map(|object| match object {
            Primitive::Pin { number, internal_pull, pull_resistance_range, .. } => Some((number, (*internal_pull, *pull_resistance_range))),
            _ => None,
        })
        .collect();
    let mut drawings = Vec::new();
    for unit in pin_table::layout_units(pins)? {
        let mut objects = BTreeMap::new();
        let primitives = unit
            .pins
            .into_iter()
            .map(|pin| {
                let (internal_pull, pull_resistance_range) = pulls.get(&pin.number).copied().unwrap_or_default();
                Primitive::Pin {
                    number: pin.number,
                    name: pin.name,
                    electrical_type: pin.electrical_type,
                    alternates: Vec::new(),
                    internal_pull,
                    pull_resistance_range,
                    at: pin.at,
                    appearance: Some(pin.appearance),
                }
            })
            .chain(std::iter::once(Primitive::Rectangle { min: unit.body_min, max: unit.body_max }));
        for primitive in primitives {
            objects.insert(*cursor, primitive);
            *cursor = cursor.checked_add(1).ok_or("Primitive ID limit reached.")?;
        }
        drawings.push((unit.unit, objects));
    }
    let unit_order: Vec<String> = drawings.iter().map(|(unit, _)| unit.clone()).collect();
    let mut drawings = drawings.into_iter();
    let (unit, objects) = drawings.next().ok_or("A pin table needs at least one pin to generate a symbol.")?;
    item.unit = unit;
    item.objects = objects;
    item.other_units = drawings.collect();
    if item.other_units.is_empty() {
        item.unit_order.clear();
    } else {
        if item.format == FORMAT {
            item.format = MULTI_UNIT_FORMAT.into();
        }
        item.unit_order = unit_order;
    }
    Ok(())
}

/// Keep a bounded, unpadded copy label with the complete suffix and valid UTF-8 in both editors.
fn copy_name(name: &str) -> String {
    let prefix = bounded_text(name.to_owned(), 64 - " copy".len());
    format!("{} copy", prefix.trim_end())
}

/// Bound UTF-8 text by bytes while retaining complete code points.
fn bounded_text(mut text: String, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Rotate and reflect offset vectors without translating them or tying their angle to the base land.
    #[test]
    fn set_origin_rebases_primitives_and_footprint_owned_geometry_together() {
        use crate::board::{
            slot::MechanicalSlot,
            user_artwork::{Artwork, Dimension, DimensionNote, LayerRef, LocalSide, TechnicalPurpose},
        };
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.outline_segments.push(vec![point(2_000_000, 4_000_000), point(5_000_000, 4_000_000)]);
        item.mechanical_slots.push(MechanicalSlot {
            center: point(5_000_000, 6_000_000),
            width_nm: 500_000,
            length_nm: 1_500_000,
            rotation_mdeg: 45_000,
            mounting_mask: false,
            opposite_mask: false,
        });
        item.layer_artwork.push(Artwork::Dimension(Box::new(DimensionNote {
            layer: LayerRef::Technical { purpose: TechnicalPurpose::Fabrication, side: LocalSide::Mounting },
            dimension: Dimension::Aligned { from: point(2_000_000, 4_000_000), to: point(5_000_000, 4_000_000), offset_nm: 1_000_000 },
            style: None,
            units: None,
            precision: None,
            prefix: None,
            suffix: None,
            override_text: None,
            label_at: Some(point(4_000_000, 3_000_000)),
        })));
        item.format = item.footprint_format().into();
        let mut session = Session::new(item, true).unwrap();
        let before = session.snapshot();
        let (id, primitive) = before.objects.iter().next().unwrap();
        session.execute(0, Action::SetOrigin { at: point(2_000_000, 4_000_000) }).unwrap();
        let after = session.snapshot();
        let anchor = primitive.anchor();
        assert_eq!(after.objects[id].anchor(), point(anchor.x_nm - 2_000_000, anchor.y_nm - 4_000_000));
        assert_eq!(after.outline_segments[0], vec![point(0, 0), point(3_000_000, 0)]);
        assert_eq!(after.mechanical_slots[0].center, point(3_000_000, 2_000_000));
        let Artwork::Dimension(note) = &after.layer_artwork[0] else { panic!("missing dimension") };
        assert_eq!(note.dimension, Dimension::Aligned { from: point(0, 0), to: point(3_000_000, 0), offset_nm: 1_000_000 });
        assert_eq!(note.label_at, Some(point(2_000_000, -1_000_000)));
        session.execute(session.revision(), Action::Undo).unwrap();
        let restored = session.snapshot();
        assert_eq!(restored.outline_segments, before.outline_segments);
        assert_eq!(restored.mechanical_slots, before.mechanical_slots);
        assert_eq!(restored.layer_artwork, before.layer_artwork);
    }

    /// An explicit assembly label position moves with the body when the origin is rebased, an
    /// omitted one stays omitted, and a move past the offset limit is refused before commit.
    #[test]
    fn set_origin_moves_an_explicit_assembly_label_position() {
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut item = Item::new(Kind::Footprint).unwrap();
        item.assembly_label = Some(footprint::AssemblyLabel { position: Some(point(3_000_000, -1_000_000)), rotation: Some(90), size: None });
        item.format = item.footprint_format().into();
        let mut session = Session::new(item.clone(), true).unwrap();
        session.execute(0, Action::SetOrigin { at: point(2_000_000, 4_000_000) }).unwrap();
        let label = session.snapshot().assembly_label.unwrap();
        assert_eq!(label.position, Some(point(1_000_000, -5_000_000)), "the explicit position moves with the body");
        assert_eq!(label.rotation, Some(90), "other settings are kept");

        item.assembly_label = Some(footprint::AssemblyLabel { position: None, rotation: Some(90), size: None });
        let mut session = Session::new(item.clone(), true).unwrap();
        session.execute(0, Action::SetOrigin { at: point(2_000_000, 4_000_000) }).unwrap();
        assert_eq!(session.snapshot().assembly_label.unwrap().position, None, "an omitted position keeps following the body centre");

        item.assembly_label = Some(footprint::AssemblyLabel { position: Some(point(90_000_000, 0)), rotation: None, size: None });
        let mut session = Session::new(item, true).unwrap();
        let before = session.snapshot();
        assert!(session.execute(0, Action::SetOrigin { at: point(-20_000_000, 0) }).is_err(), "the moved label would pass the offset limit");
        assert_eq!(session.snapshot().assembly_label, before.assembly_label, "a refused move commits nothing");
        assert_eq!(session.revision(), 0);
    }

    #[test]
    fn pad_stack_features_follow_authoring_transform() {
        use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack};
        use crate::library_graphics::Transform;

        let mut pad = footprint::basic_components("header-1x02-254").unwrap().pads[0].clone();
        let opening = OffsetLand {
            geometry: crate::board::padstack::LandGeometry { rotation: 25, ..pad.land() },
            offset: Point { x_nm: 90_000, y_nm: -40_000 },
        };
        let feature = LayerFeature::Shape { land: opening.clone() };
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: feature.clone() }],
            mounting_mask: Some(feature.clone()),
            opposite_mask: Some(LayerFeature::Omitted),
            mounting_paste: Some(feature.clone()),
            opposite_paste: Some(feature.clone()),
            opposite_paste_openings: vec![opening.clone(), opening],
            ..PadStack::default()
        }));
        let transform = Transform {
            pivot: Point { x_nm: -120_000, y_nm: 80_000 },
            offset: Point { x_nm: 20_000, y_nm: -15_000 },
            quarter_turns: 1,
            mirror_x: true,
            mirror_y: false,
        };
        let center = transform.point(pad.center).unwrap();
        let Primitive::Pad { pad } = (Primitive::Pad { pad }).transformed(transform).unwrap() else { panic!("expected pad") };
        assert_eq!(pad.center, center);
        let stack = pad.pad_stack.unwrap();
        assert_eq!(stack.opposite_mask, Some(LayerFeature::Omitted));
        for feature in [Some(stack.copper[0].feature.clone()), stack.mounting_mask, stack.mounting_paste, stack.opposite_paste] {
            let Some(LayerFeature::Shape { land }) = feature else { panic!("expected transformed land") };
            assert_eq!(land.offset, Point { x_nm: 40_000, y_nm: -90_000 });
            assert_eq!(land.geometry.rotation, 245);
        }
        assert_eq!(stack.opposite_paste_openings.len(), 2);
        for land in &stack.opposite_paste_openings {
            assert_eq!(land.offset, Point { x_nm: 40_000, y_nm: -90_000 });
            assert_eq!(land.geometry.rotation, 245);
        }
    }

    /// Migrate legacy-only pads in a mixed draft, but reject both representations on one pad.
    #[test]
    fn pad_stack_export_rejects_conflicting_geometry() {
        use crate::board::padstack::{LayerFeature, PadStack};

        let definition = footprint::basic_components("header-1x02-254").unwrap();
        let mut draft = Item::from_footprint(&definition).unwrap();
        let Primitive::Pad { pad: legacy } = draft.objects.get_mut(&1).unwrap() else { panic!("expected pad") };
        legacy.opposite_copper = Some(Box::new(crate::board::padstack::LandGeometry { width_nm: legacy.width_nm + 30_000, ..legacy.land() }));
        let Primitive::Pad { pad: current } = draft.objects.get_mut(&2).unwrap() else { panic!("expected pad") };
        let stack = PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() };
        current.pad_stack = Some(Box::new(stack.clone()));
        let exported = draft.native().unwrap();
        assert_eq!(exported["format"], footprint::CURRENT_FORMAT);
        assert_eq!(exported["pads"][0]["pad_stack"]["copper"][0]["layer"]["side"], "opposite");
        assert_eq!(exported["pads"][1]["pad_stack"]["mounting_mask"]["kind"], "omitted");

        let Primitive::Pad { pad: conflicting } = draft.objects.get_mut(&1).unwrap() else { panic!("expected pad") };
        conflicting.pad_stack = Some(Box::new(stack));
        assert!(draft.native().is_err());
    }

    /// Combining a pad stack with courtyard metadata uses library-item/13 and footprint/22,
    /// while clearing the courtyard metadata restores library-item/9 and keeps footprint/22.
    #[test]
    fn pad_stack_with_courtyard_height_uses_current_formats_and_reverts_when_cleared() {
        use crate::board::padstack::{LayerFeature, PadStack};

        let definition = footprint::basic_components("header-1x02-254").unwrap();
        let mut draft = Item::from_footprint(&definition).unwrap();
        let Primitive::Pad { pad } = draft.objects.get_mut(&2).unwrap() else { panic!("expected pad") };
        pad.pad_stack = Some(Box::new(PadStack { mounting_mask: Some(LayerFeature::Omitted), ..PadStack::default() }));
        draft.refresh_footprint_format();
        assert_eq!(draft.format, PADSTACK_ITEM_FORMAT);
        assert_eq!(draft.export_native().unwrap()["format"], footprint::CURRENT_FORMAT);

        draft.courtyard_required = true;
        draft.assembly_label = Some(footprint::AssemblyLabel { rotation: Some(90), ..Default::default() });
        draft.refresh_footprint_format();
        assert_eq!(draft.format, COURTYARD_HEIGHT_ITEM_FORMAT);
        let exported = draft.export_native().unwrap();
        assert_eq!(exported["format"], footprint::CURRENT_FORMAT);
        assert_eq!(exported["courtyard_required"], true);
        assert_eq!(exported["assembly_label"], serde_json::json!({"rotation": 90}));
        assert_eq!(exported["pads"][1]["pad_stack"]["mounting_mask"]["kind"], "omitted");
        let parsed = footprint::read_saved(&serde_json::to_vec(&exported).unwrap()).unwrap();
        assert!(parsed.has_padstacks() && parsed.has_height_content() && parsed.assembly_label.is_some());
        let reopened = Item::edit_footprint(&parsed).unwrap();
        assert_eq!(reopened.format, COURTYARD_HEIGHT_ITEM_FORMAT);

        draft.courtyard_required = false;
        draft.refresh_footprint_format();
        assert_eq!(draft.format, PADSTACK_ITEM_FORMAT);
        assert_eq!(draft.export_native().unwrap()["format"], footprint::CURRENT_FORMAT);
    }

    /// Opening the wrong PCBcraft file names what it is and the next step instead of the parser's
    /// missing-field text (#615); unrelated or damaged input keeps the parser detail.
    #[test]
    fn decoding_another_file_kind_explains_what_was_chosen() {
        let decode = |value: serde_json::Value| Item::decode_file(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        let manifest = decode(serde_json::json!({"format":"pcbcraft-library/1","id":"mcu","name":"MCU","license":"MIT"}));
        assert!(manifest.starts_with("This is a library manifest (library.json)"), "{manifest}");
        let published = footprint::basic_components("resistor-0402").unwrap();
        let native = serde_json::to_value(&*published).unwrap();
        assert!(native["format"].as_str().unwrap().starts_with("pcbcraft-footprint/"));
        let footprint = decode(native);
        assert!(footprint.starts_with("This is a published footprint"), "{footprint}");
        // Read-only sources offer Edit copy instead of Edit, so both messages name it.
        assert!(footprint.ends_with("choose Edit, or Edit copy if the library is read-only."), "{footprint}");
        let symbol = decode(serde_json::json!({"format":"pcbcraft-symbol/8","id":"r"}));
        assert!(symbol.starts_with("This is a published symbol"), "{symbol}");
        assert!(symbol.ends_with("choose Edit, or Edit copy if the library is read-only."), "{symbol}");
        assert_eq!(
            decode(serde_json::json!({"format":"pcbcraft-part/2"})),
            "This is a pcbcraft-part/2 file, not an editable library item (.pcitem.json)."
        );
        let long = format!("pcbcraft-{}", "x".repeat(100));
        assert!(decode(serde_json::json!({ "format": long })).starts_with("This file is not a PCBcraft library item (.pcitem.json): "));
        assert!(decode(serde_json::json!({"hello":1})).starts_with("This file is not a PCBcraft library item (.pcitem.json): "));
        let damaged = decode(serde_json::json!({"format":"pcbcraft-library-item/8"}));
        assert!(damaged.starts_with("This library item could not be read: missing field"), "{damaged}");
    }

    /// Stable IDs and source preservation survive geometry edits, undo, redo and reopening.
    #[test]
    fn footprint_authoring_preserves_source_and_history() {
        let original = footprint::basic_components("resistor-0402").unwrap();
        let before = (*original).clone();
        let mut s = Session::new(Item::from_footprint(&original).unwrap(), false).unwrap();
        let first = s.snapshot();
        let id = *first.objects.keys().next().unwrap();
        let Primitive::Pad { mut pad } = first.objects[&id].clone() else { panic!("pad expected") };
        pad.width_nm += 50_000;
        s.execute(0, Action::Replace { object: id, primitive: Primitive::Pad { pad } }).unwrap();
        assert_ne!(s.snapshot(), first);
        assert_eq!(*original, before);
        assert_eq!(s.snapshot().original_source.as_ref(), Some(&before.source));
        let changed = s.snapshot();
        assert_eq!(Item::decode(&changed.encode().unwrap()).unwrap(), *changed);
        s.execute(1, Action::Undo).unwrap();
        assert_eq!(s.snapshot().native().unwrap(), first.native().unwrap());
        assert!(s.execute(1, Action::Redo).is_err());
        s.execute(2, Action::Redo).unwrap();
        assert_eq!(s.snapshot(), changed);
    }
    /// Invalid identities cannot partially alter a draft or consume an object ID.
    #[test]
    fn invalid_and_duplicate_geometry_is_atomic() {
        let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let before = s.snapshot();
        assert!(s.execute(0, Action::Insert { primitive: before.objects[&1].clone() }).is_err());
        assert_eq!(s.snapshot(), before);
        assert_eq!(s.revision(), 0);
        assert!(s.execute(0, Action::Delete { objects: vec![1, 999] }).is_err());
        assert_eq!(s.snapshot(), before);
        let Primitive::Pad { mut pad } = before.objects[&1].clone() else { panic!("pad expected") };
        pad.number = "3".into();
        s.execute(0, Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
        assert!(s.snapshot().objects.contains_key(&4));
        s.mark_saved(before);
        assert!(s.dirty());
    }
    /// A starter is clean until an edit, and clean again once Undo takes every edit back. It never
    /// counts as saved, and after a save it is an ordinary document.
    #[test]
    fn a_starter_is_dirty_only_while_it_is_edited() {
        for kind in [Kind::Symbol, Kind::Footprint] {
            let mut s = Session::starter(Item::new(kind).unwrap()).unwrap();
            assert!(!s.dirty());
            assert_eq!(s.inspect()["saved_content_revision"], Value::Null);
            let object = *s.snapshot().objects.keys().next().unwrap();
            s.execute(0, Action::Delete { objects: vec![object] }).unwrap();
            assert!(s.dirty());
            let edited = s.snapshot();
            s.execute(1, Action::Undo).unwrap();
            assert!(!s.dirty());
            s.execute(2, Action::Redo).unwrap();
            assert!(s.dirty());
            s.mark_saved(edited);
            s.execute(3, Action::Undo).unwrap();
            assert!(s.dirty(), "the saved item differs from the starter");
            assert!(Session::new(Item::new(kind).unwrap(), false).unwrap().dirty(), "a new item that was asked for");
        }
    }
    /// Native terminal checks and deterministic encoding apply to symbol authoring too.
    #[test]
    fn symbol_terminals_validate_and_save_deterministically() {
        let definition = library::basic_components().symbol("connector").unwrap();
        let item = Item::from_symbol(definition).unwrap();
        let bytes = item.encode().unwrap();
        assert_eq!(Item::decode(&bytes).unwrap().encode().unwrap(), bytes);
        let mut s = Session::new(item, true).unwrap();
        assert!(!s.dirty());
        let Primitive::Pin { number, name, electrical_type, .. } = s.snapshot().objects[&1].clone() else { panic!("pin expected") };
        assert!(
            s.execute(
                0,
                Action::Replace {
                    object: 1,
                    primitive: Primitive::Pin {
                        number,
                        name,
                        electrical_type,
                        alternates: Vec::new(),
                        internal_pull: None,
                        pull_resistance_range: None,
                        at: Point { x_nm: 500_000_001, y_nm: 0 },
                        appearance: None
                    }
                }
            )
            .is_err()
        );
        assert!(!s.dirty());
    }
    /// Replace pin 1 (object 1) of a new symbol draft with a copy at `at`.
    fn move_pin(s: &mut Session, at: Point) -> Result<u64, String> {
        let mut primitive = s.snapshot().objects[&1].clone();
        let Primitive::Pin { at: point, .. } = &mut primitive else { panic!("pin expected") };
        *point = at;
        s.execute(s.revision(), Action::Replace { object: 1, primitive })
    }
    /// An edit beyond the format-5 pin grid or reach moves a draft to the smallest format that
    /// holds it in the same Undo step; symbols that still fit keep their format and bytes.
    #[test]
    fn symbol_drafts_move_to_the_smallest_format_that_holds_their_pins() {
        let mut s = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let original = s.snapshot().export_native().unwrap().to_string();
        // Inside 12.7 mm on the grid: no promotion, and undo restores the exact bytes.
        move_pin(&mut s, Point { x_nm: -5_080_000, y_nm: 12_700_000 }).unwrap();
        assert_eq!(s.snapshot().format(), FORMAT);
        assert_eq!(s.snapshot().native().unwrap()["format"], library::SYMBOL_FORMAT_V5);
        s.execute(s.revision(), Action::Undo).unwrap();
        assert_eq!(s.snapshot().export_native().unwrap().to_string(), original);
        // Pin 8 of a seven-pin column at 2.54 mm pitch: format 6 is enough.
        let pin_8 = Point { x_nm: -5_080_000, y_nm: 15_240_000 };
        move_pin(&mut s, pin_8).unwrap();
        assert_eq!(s.snapshot().format(), EXACT_SYMBOL_FORMAT);
        let exported = library::parse_symbol(&s.snapshot().export_native().unwrap().to_string()).unwrap();
        assert_eq!(exported.format(), library::SYMBOL_FORMAT_V6);
        assert_eq!(exported.pins()[0].offset, pin_8);
        let reopened = Item::decode(&s.snapshot().encode().unwrap()).unwrap();
        assert_eq!(reopened.encode().unwrap(), s.snapshot().encode().unwrap());
        // Off the grid within 12.7 mm also needs format 6.
        s.execute(s.revision(), Action::Undo).unwrap();
        assert_eq!(s.snapshot().format(), FORMAT);
        assert_eq!(s.snapshot().export_native().unwrap().to_string(), original);
        move_pin(&mut s, Point { x_nm: -5_080_001, y_nm: 0 }).unwrap();
        assert_eq!(s.snapshot().format(), EXACT_SYMBOL_FORMAT);
        // Beyond 100 mm needs format 8; beyond 500 mm stays refused with the wide limit.
        move_pin(&mut s, Point { x_nm: -5_080_000, y_nm: 150_000_000 }).unwrap();
        assert_eq!(s.snapshot().format(), WIDE_SYMBOL_FORMAT);
        assert_eq!(s.snapshot().native().unwrap()["format"], library::SYMBOL_FORMAT_V8);
        let revision = s.revision();
        assert!(move_pin(&mut s, Point { x_nm: -5_080_000, y_nm: 600_000_000 }).unwrap_err().contains("500 mm"));
        assert_eq!((s.revision(), s.snapshot().format()), (revision, WIDE_SYMBOL_FORMAT));
        for _ in 0..2 {
            s.execute(s.revision(), Action::Undo).unwrap();
        }
        assert_eq!(s.snapshot().format(), FORMAT);
        // Promotion never turns coincident pins into a shared contact.
        assert!(move_pin(&mut s, Point { x_nm: 5_080_000, y_nm: 0 }).unwrap_err().contains("shares a position"));
        let mut far = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let rectangle = Primitive::Rectangle { min: Point { x_nm: 0, y_nm: 0 }, max: Point { x_nm: 1_000_000, y_nm: 150_000_000 } };
        far.execute(0, Action::Replace { object: 2, primitive: rectangle }).unwrap();
        assert_eq!(far.snapshot().format(), WIDE_SYMBOL_FORMAT);
        far.execute(far.revision(), Action::Undo).unwrap();
        assert_eq!(far.snapshot().format(), FORMAT);
    }
    /// A draft promoted to format 8 keeps refusing coincident pins in later edits, while a
    /// format-7 draft moves to format 8 with its shared contacts and may add more.
    #[test]
    fn promoted_drafts_keep_refusing_shared_contacts() {
        let far = Primitive::Rectangle { min: Point { x_nm: 0, y_nm: 0 }, max: Point { x_nm: 1_000_000, y_nm: 150_000_000 } };
        let onto_pin_2 = Point { x_nm: 5_080_000, y_nm: 0 };
        let mut s = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        s.execute(0, Action::Replace { object: 2, primitive: far.clone() }).unwrap();
        assert_eq!(s.snapshot().format(), WIDE_SYMBOL_FORMAT);
        move_pin(&mut s, Point { x_nm: -7_620_000, y_nm: 0 }).unwrap();
        let revision = s.revision();
        assert!(move_pin(&mut s, onto_pin_2).unwrap_err().contains("shares a position"));
        assert_eq!(s.revision(), revision);

        let mut item = Item::new(Kind::Symbol).unwrap();
        item.format = SHARED_CONTACT_FORMAT.into();
        let mut s = Session::new(item, false).unwrap();
        move_pin(&mut s, onto_pin_2).unwrap();
        s.execute(s.revision(), Action::Replace { object: 2, primitive: far }).unwrap();
        assert_eq!(s.snapshot().format(), WIDE_SYMBOL_FORMAT);
        assert_eq!(s.snapshot().shared_pin_position().as_deref(), Some("2"));
        move_pin(&mut s, Point { x_nm: -7_620_000, y_nm: 0 }).unwrap();
        move_pin(&mut s, onto_pin_2).unwrap();
    }
    /// Standalone exports use existing schemas and cannot bypass an unrecorded source license.
    #[test]
    fn native_exports_validate_and_unknown_sources_require_a_license() {
        let item = Item::new(Kind::Symbol).unwrap();
        let native = item.export_native().unwrap();
        let parsed = library::parse_symbol(&native.to_string()).unwrap();
        assert_eq!(parsed.id, item.id);
        assert_eq!(parsed.pins().len(), 2);
        let footprint = Item::new(Kind::Footprint).unwrap();
        let parsed: footprint::FootprintDefinition = serde_json::from_value(footprint.export_native().unwrap()).unwrap();
        parsed.validate().unwrap();
        let unknown = library::parse_symbol(&native.to_string()).unwrap();
        let fork = Item::from_symbol(&unknown).unwrap();
        assert_eq!(fork.license, "Not recorded");
        assert!(fork.encode().is_err());
        assert!(fork.export_native().is_err());
    }
    /// Save/reopen retains allocations beyond undo and rejects ambiguous primitive records.
    #[test]
    fn allocation_survives_history_save_and_reopen() {
        let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let outline = s.snapshot().objects[&3].clone();
        s.execute(0, Action::Delete { objects: vec![3] }).unwrap();
        s.execute(1, Action::Insert { primitive: outline.clone() }).unwrap();
        assert!(s.snapshot().objects.contains_key(&4));
        s.execute(2, Action::Undo).unwrap();
        let item = Item::decode(&s.snapshot().encode().unwrap()).unwrap();
        let mut reopened = Session::new(item, true).unwrap();
        reopened.execute(0, Action::Insert { primitive: outline }).unwrap();
        assert!(reopened.snapshot().objects.contains_key(&5));
        assert_eq!(reopened.snapshot().revision, 4);
        let original = Item::new(Kind::Footprint).unwrap();
        let bytes = serde_json::to_string(&original).unwrap();
        let primitive = serde_json::to_string(&original.objects[&1]).unwrap();
        let duplicate = bytes.replace("\"objects\":{", &format!("\"objects\":{{\"1\":{primitive},"));
        assert!(Item::decode(duplicate.as_bytes()).is_err());
        let mut alias = serde_json::to_value(&original).unwrap();
        alias["objects"] = json!({"01":original.objects[&1]});
        assert!(Item::decode(&serde_json::to_vec(&alias).unwrap()).is_err());
    }
}
#[test]
/// Cover the two prototype migrations and the unchanged courtyard draft assignment.
fn simulation_draft_formats_upgrade_without_reusing_the_footprint_envelope() {
    for (text, old, current) in [
        (include_str!("../../../libraries/simulation/symbols/voltage-source.json"), COURTYARD_HEIGHT_ITEM_FORMAT, SIMULATION_SYMBOL_FORMAT),
        (include_str!("../../../libraries/simulation/symbols/npn.json"), SIMULATION_SYMBOL_FORMAT, SEMICONDUCTOR_SYMBOL_FORMAT),
    ] {
        let symbol = library::parse_symbol(text).unwrap();
        let draft = Item::from_symbol(&symbol).unwrap();
        assert_eq!(draft.format, current);
        let mut prototype = serde_json::to_value(&draft).unwrap();
        prototype["format"] = json!(old);
        let reopened = Item::decode(&serde_json::to_vec(&prototype).unwrap()).unwrap();
        assert_eq!(reopened.format, current);
        assert_eq!(reopened.native().unwrap(), draft.native().unwrap());
    }
}
