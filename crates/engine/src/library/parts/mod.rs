//! Native library record contracts: parts, categories, values, packages, manufacturer parts and 3D models.
mod binding;
mod category;
pub use binding::{Alignment, FULL_TURN_MDEG, ModelBinding, RotationMdeg, format_rotation_degrees, parse_rotation_degrees};
mod codec;
pub(crate) use codec::unique_map;
mod definition;
mod manufacturer;
mod model;
pub use model::{
    Geometry, GeometryKind, MAX_MODEL_BYTES, MAX_ORIGIN_OFFSET_NM, MODEL_FORMAT, ModelRecord, PointNm, Redistribution, SourceFrame, UpAxis,
};
pub(crate) mod mapping;
pub use mapping::PadIds;
mod package;
mod pin_map;
pub use pin_map::{PinMap, PinMapChange, PinMapEdit, PinMapPreview, PinMapRow, ReleasedPad};
mod quantity;
mod reference;
mod requirement;
pub use manufacturer::{MANUFACTURER_PART_FORMAT, ManufacturerPart};
pub use requirement::{Requirement, requirements_schema, unit_requirements_schema};
mod supply_range;
pub mod tolerance;
mod value;
pub use category::{Category, CategoryBinding, Field, FieldType, field_id};
pub(crate) use definition::PartFormatError;
pub use definition::{CapacitorPolarity, PartDefinition, PartLink};
pub use package::{
    MAX_MAP_REVIEW_FINDINGS, MAX_MAP_REVIEW_ID_BYTES, MAX_MAP_REVIEW_INVENTORY_ENTRIES, Package, PackageMapFinding, PackageMapFindingKind,
    PackageMapReview,
};
pub use quantity::{Quantity, decimal, display_quantity};
pub use reference::Reference;
pub use supply_range::SupplyRange;
pub(crate) use supply_range::compare_decimal;
pub use value::Value;
/// Historical reusable part format with optional drawings.
pub const PART_FORMAT: &str = "pcbcraft-part/2";
/// Native part envelope reserved for records with an authored terminal supply range.
pub const RATED_PART_FORMAT: &str = "pcbcraft-part/4";
/// Native part envelope for records carrying human-facing search metadata, with or without ratings.
pub const METADATA_PART_FORMAT: &str = "pcbcraft-part/5";
/// Current native format for newly authored parts, with optional ratings and metadata.
pub const CURRENT_PART_FORMAT: &str = "pcbcraft-part/6";
/// Native format for parts whose packages carry a 3D model binding. Writers use it only while a
/// binding is present; see [`PartDefinition::authored_format`].
pub const BOUND_PART_FORMAT: &str = "pcbcraft-part/7";
/// Generic part declaring a polarized capacitor, with or without package models.
pub const POLARIZED_PART_FORMAT: &str = "pcbcraft-part/8";
/// Maximum authored supply ranges per part, shared by draft editing, native decoding and the part/4 schema.
pub const MAX_TERMINAL_RATINGS: usize = 128;
/// Retained electrical-only records preserve their original encoding.
pub const LEGACY_PART_FORMAT: &str = "pcbcraft-part/1";
/// Longest authored part description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 512;
/// Most search keywords on one part.
pub const MAX_KEYWORDS: usize = 16;
/// Longest stored keyword, in characters.
pub const MAX_KEYWORD_CHARS: usize = 64;
/// Most reference links on one part.
pub const MAX_LINKS: usize = 8;
/// Longest link label, in characters.
pub const MAX_LINK_LABEL_CHARS: usize = 64;
/// Longest link URL, in characters, shared with the manufacturer datasheet field.
pub const MAX_LINK_URL_CHARS: usize = 2048;
/// Published typed category record format.
pub const CATEGORY_FORMAT: &str = "pcbcraft-category/1";
#[cfg(test)]
mod tests;
