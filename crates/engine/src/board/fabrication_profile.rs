//! Portable, self-contained fabrication capability profiles in canonical units.
//!
//! A fabrication profile declares process limits, via capabilities, silkscreen limits and optional
//! offered stackups with embedded pinned materials. Unspecified fields remain unknown rather than
//! implying zero or permission to use a capability. Profiles carry no machine-local paths,
//! credentials, executable rules or required network lookups.

use super::{
    materials::{Material, Source},
    setup::BoardSetup,
};
use pcbcraft_units::{MAX_LENGTH_NM, NM_PER_MIL, NM_PER_MM, quantity::validate_quantity};
use serde::{Deserialize, Serialize, de::DeserializeSeed as _};
use std::{collections::BTreeSet, io::Write};
use uuid::Uuid;

mod command_schema;
mod pinning;
#[cfg(test)]
mod pinning_tests;
pub mod preparation;
#[cfg(test)]
pub(crate) use pinning_tests::install_test_profile;
#[cfg(test)]
mod tests;

pub use pinning::{
    Adoption, Catalog, MAX_CATALOG_BYTES, MAX_PROFILES, MAX_REVISIONS, PIN_FABRICATION_PROFILE, ProfileHead, RevisionWatermark,
    SET_FABRICATION_PROFILE,
};
pub(crate) use pinning::{CatalogEncoding, CatalogValidation, command_uuid, content_schema, parse_command_content, parse_pin, pin_schema};

/// Maximum portable fabrication profile payload in bytes, enforced on incoming input before
/// parsing and on canonical pretty-printed JSON export (including its trailing newline).
pub const MAX_PROFILE_BYTES: usize = 1_048_576;
/// Error returned when an incoming profile payload exceeds [`MAX_PROFILE_BYTES`] before parsing.
const INPUT_SIZE_ERROR: &str = "Fabrication profile exceeds 1 MiB.";
/// Error returned when canonical pretty JSON export (with trailing newline) exceeds [`MAX_PROFILE_BYTES`].
const CANONICAL_SIZE_ERROR: &str = "Fabrication profile exceeds 1 MiB in canonical JSON.";
/// Current portable fabrication profile format identifier.
pub const CURRENT_FORMAT: &str = "pcbcraft-fabrication-profile/1";
/// Canonical length unit stored in portable fabrication profiles.
pub const CANONICAL_LENGTH_UNIT: &str = "nm";
/// Canonical dimensionless ratio unit stored in portable fabrication profiles.
pub const CANONICAL_RATIO_UNIT: &str = "1";
/// Maximum copper or hole constraint dimension (100 mm in nanometres).
pub const MAX_DIMENSION_NM: i64 = 100_000_000;
/// Maximum silkscreen dimension or clearance (10 mm in nanometres).
pub const MAX_SILKSCREEN_NM: i64 = 10_000_000;
/// Maximum supported copper layer index in via span declarations.
pub const MAX_COPPER_LAYERS: u16 = 64;
/// Maximum permitted spans per via capability group.
pub const MAX_VIA_SPANS: usize = 64;
/// Maximum offered stackups embedded in one fabrication profile.
pub const MAX_OFFERED_STACKUPS: usize = 32;
/// Maximum supported stacked microvia levels.
pub const MAX_MICROVIA_STACK_LEVELS: u8 = 8;
/// Maximum aspect ratio accepted for drilled or laser-formed vias.
const MAX_ASPECT_RATIO_WHOLE: u32 = 100;

/// Explicit canonical units declaration carried by every portable profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalUnits {
    /// Stored unit for all `*_nm` length constraints; must be `"nm"`.
    pub length: String,
    /// Stored unit for dimensionless ratios such as aspect ratios; must be `"1"`.
    pub ratio: String,
}

impl Default for CanonicalUnits {
    /// Canonical storage units used by every exported fabrication profile.
    fn default() -> Self {
        Self { length: CANONICAL_LENGTH_UNIT.into(), ratio: CANONICAL_RATIO_UNIT.into() }
    }
}

impl CanonicalUnits {
    /// Refuse non-canonical storage units so display units never become persisted schema units.
    fn validate(&self) -> Result<(), String> {
        if self.length != CANONICAL_LENGTH_UNIT {
            return Err(format!("Unsupported length unit \"{}\"; fabrication profiles store canonical \"{CANONICAL_LENGTH_UNIT}\".", self.length));
        }
        if self.ratio != CANONICAL_RATIO_UNIT {
            return Err(format!("Unsupported ratio unit \"{}\"; fabrication profiles store canonical \"{CANONICAL_RATIO_UNIT}\".", self.ratio));
        }
        Ok(())
    }
}

/// Process copper limits in whole nanometres. Omitted fields remain unspecified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopperConstraints {
    /// Minimum etched conductor width, strictly positive when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_trace_width_nm: Option<i64>,
    /// Minimum etched copper-to-copper spacing, strictly positive when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_copper_spacing_nm: Option<i64>,
    /// Minimum copper-to-board-edge clearance; zero is distinct from unspecified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub copper_to_edge_clearance_nm: Option<i64>,
}

impl CopperConstraints {
    /// Validate present copper dimensions while preserving the distinction between zero and unset.
    fn validate(&self) -> Result<(), String> {
        validate_optional_range("Minimum trace width", self.min_trace_width_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum copper spacing", self.min_copper_spacing_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Copper-to-edge clearance", self.copper_to_edge_clearance_nm, 0, MAX_DIMENSION_NM)
    }
}

/// Process hole and via land limits with explicit finished-hole vs tool-drill meanings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoleConstraints {
    /// Minimum finished (post-plating) diameter for plated holes.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_finished_plated_hole_nm: Option<i64>,
    /// Minimum mechanical tool drill diameter for plated holes.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_tool_drill_plated_nm: Option<i64>,
    /// Minimum finished diameter for non-plated holes.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_finished_unplated_hole_nm: Option<i64>,
    /// Minimum mechanical tool drill diameter for non-plated holes.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_tool_drill_unplated_nm: Option<i64>,
    /// Minimum via pad or land outer diameter.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_via_land_diameter_nm: Option<i64>,
    /// Minimum radial copper annular ring; zero allows tangency and is distinct from unset.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_annular_ring_nm: Option<i64>,
    /// Minimum wall-to-wall clearance between adjacent holes.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_hole_to_hole_clearance_nm: Option<i64>,
}

impl HoleConstraints {
    /// Validate hole limits, finished-hole vs tool-drill coherence and via land vs annular ring.
    fn validate(&self) -> Result<(), String> {
        validate_optional_range("Minimum finished plated hole", self.min_finished_plated_hole_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum tool drill plated hole", self.min_tool_drill_plated_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum finished unplated hole", self.min_finished_unplated_hole_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum tool drill unplated hole", self.min_tool_drill_unplated_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum via land diameter", self.min_via_land_diameter_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum annular ring", self.min_annular_ring_nm, 0, MAX_DIMENSION_NM)?;
        validate_optional_range("Minimum hole-to-hole clearance", self.min_hole_to_hole_clearance_nm, 1, MAX_DIMENSION_NM)?;
        if let (Some(finished), Some(drill)) = (self.min_finished_plated_hole_nm, self.min_tool_drill_plated_nm)
            && finished > drill
        {
            return Err("Minimum finished plated hole must not exceed minimum tool drill plated hole.".into());
        }
        if let (Some(finished), Some(drill)) = (self.min_finished_unplated_hole_nm, self.min_tool_drill_unplated_nm)
            && finished > drill
        {
            return Err("Minimum finished unplated hole must not exceed minimum tool drill unplated hole.".into());
        }
        if let (Some(land), Some(ring)) = (self.min_via_land_diameter_nm, self.min_annular_ring_nm)
            && land <= 2 * ring
        {
            return Err("Minimum via land diameter must exceed twice the minimum annular ring.".into());
        }
        Ok(())
    }
}

/// One permitted 1-based copper layer span for a blind, buried or microvia structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViaLayerSpan {
    /// Upper copper layer index in stack order (1-based).
    pub start_copper_index: u16,
    /// Lower copper layer index in stack order (1-based, strictly greater than start).
    pub end_copper_index: u16,
}

impl ViaLayerSpan {
    /// Reject zero, reversed, self-looping or out-of-range layer spans.
    fn validate(self, label: &str) -> Result<(), String> {
        if self.start_copper_index == 0 || self.end_copper_index > MAX_COPPER_LAYERS || self.start_copper_index >= self.end_copper_index {
            return Err(format!(
                "{label} span ({}, {}) requires 1 <= start_copper_index < end_copper_index <= {MAX_COPPER_LAYERS}.",
                self.start_copper_index, self.end_copper_index
            ));
        }
        Ok(())
    }
}

/// Process policy for stacked or staggered via constructions; omission means unspecified.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstructionPolicy {
    Allowed,
    Restricted,
    Prohibited,
}

impl<'de> Deserialize<'de> for ConstructionPolicy {
    /// Accept only the published string variants, not externally tagged maps.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "allowed" => Ok(Self::Allowed),
            "restricted" => Ok(Self::Restricted),
            "prohibited" => Ok(Self::Prohibited),
            value => Err(serde::de::Error::unknown_variant(value, &["allowed", "restricted", "prohibited"])),
        }
    }
}

/// Through-hole via capability declaration. Omitting this group leaves capability unspecified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThroughViaCapability {
    /// Whether this process supports through-board vias.
    pub supported: bool,
    /// Minimum mechanical tool drill diameter for through vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_drill_nm: Option<i64>,
    /// Minimum finished (post-plating) hole diameter for through vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_finished_hole_nm: Option<i64>,
    /// Minimum through-via land diameter.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_land_diameter_nm: Option<i64>,
    /// Minimum radial annular ring for through vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_annular_ring_nm: Option<i64>,
    /// Maximum thickness-to-drill aspect ratio as a canonical decimal in unit `"1"`.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_aspect_ratio: Option<String>,
}

impl ThroughViaCapability {
    /// Enforce agreement between process support, hole meanings, land diameter and aspect ratio.
    fn validate(&self) -> Result<(), String> {
        if !self.supported {
            if self.min_drill_nm.is_some()
                || self.min_finished_hole_nm.is_some()
                || self.min_land_diameter_nm.is_some()
                || self.min_annular_ring_nm.is_some()
                || self.max_aspect_ratio.is_some()
            {
                return Err("Unsupported through-via capability must not declare dimensions or aspect ratios.".into());
            }
            return Ok(());
        }
        validate_via_geometry(
            "Through-via",
            self.min_drill_nm,
            self.min_finished_hole_nm,
            self.min_land_diameter_nm,
            self.min_annular_ring_nm,
            self.max_aspect_ratio.as_deref(),
        )
    }
}

/// Blind or buried via capability declaration. When supported, valid spans and dimensions are required.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlindBuriedViaCapability {
    /// Whether this process supports blind or buried vias.
    pub supported: bool,
    /// Permitted copper layer spans; required and non-empty when supported.
    #[serde(default, deserialize_with = "keyed_list", skip_serializing_if = "Vec::is_empty")]
    pub permitted_spans: Vec<ViaLayerSpan>,
    /// Minimum mechanical tool drill diameter for blind or buried vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_drill_nm: Option<i64>,
    /// Minimum finished (post-plating) hole diameter for blind or buried vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_finished_hole_nm: Option<i64>,
    /// Minimum land diameter; required when supported.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_land_diameter_nm: Option<i64>,
    /// Minimum radial annular ring for blind or buried vias.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_annular_ring_nm: Option<i64>,
    /// Maximum depth-to-drill aspect ratio as a canonical decimal in unit `"1"`.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_aspect_ratio: Option<String>,
    /// Policy for stacked blind or buried vias when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub stacked: Option<ConstructionPolicy>,
    /// Policy for staggered blind or buried vias when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub staggered: Option<ConstructionPolicy>,
}

impl BlindBuriedViaCapability {
    /// Refuse unchecked boolean support; supported blind/buried vias require spans and dimensions.
    fn validate(&self) -> Result<(), String> {
        if !self.supported {
            if !self.permitted_spans.is_empty()
                || self.min_drill_nm.is_some()
                || self.min_finished_hole_nm.is_some()
                || self.min_land_diameter_nm.is_some()
                || self.min_annular_ring_nm.is_some()
                || self.max_aspect_ratio.is_some()
                || self.stacked.is_some()
                || self.staggered.is_some()
            {
                return Err("Unsupported blind/buried via capability must not declare spans, dimensions or policies.".into());
            }
            return Ok(());
        }
        validate_spans("Blind/buried via", &self.permitted_spans)?;
        if self.min_drill_nm.is_none() && self.min_finished_hole_nm.is_none() {
            return Err("Supported blind/buried via capability requires min_drill_nm or min_finished_hole_nm.".into());
        }
        if self.min_land_diameter_nm.is_none() {
            return Err("Supported blind/buried via capability requires min_land_diameter_nm.".into());
        }
        validate_via_geometry(
            "Blind/buried via",
            self.min_drill_nm,
            self.min_finished_hole_nm,
            self.min_land_diameter_nm,
            self.min_annular_ring_nm,
            self.max_aspect_ratio.as_deref(),
        )
    }
}

/// Microvia capability declaration. Process support cannot be an unchecked boolean: permitted
/// spans, dimensions, aspect ratio and stacking restrictions must agree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MicroviaCapability {
    /// Whether this process supports microvias.
    pub supported: bool,
    /// Permitted copper layer spans; required and non-empty when supported.
    #[serde(default, deserialize_with = "keyed_list", skip_serializing_if = "Vec::is_empty")]
    pub permitted_spans: Vec<ViaLayerSpan>,
    /// Minimum microvia diameter; required when supported.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_diameter_nm: Option<i64>,
    /// Maximum microvia diameter when bounded by the process.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_diameter_nm: Option<i64>,
    /// Minimum capture/target land diameter; required when supported.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_land_diameter_nm: Option<i64>,
    /// Minimum radial annular ring around a microvia.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_annular_ring_nm: Option<i64>,
    /// Maximum dielectric-depth-to-diameter aspect ratio in unit `"1"`; required when supported.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_aspect_ratio: Option<String>,
    /// Policy for stacked microvias when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub stacked: Option<ConstructionPolicy>,
    /// Policy for staggered microvias when specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub staggered: Option<ConstructionPolicy>,
    /// Maximum stacked microvia levels (1 for single-level only, 2..=8 for stacked).
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_stacked_levels: Option<u8>,
}

impl MicroviaCapability {
    /// Validate microvia capability so spans, dimensions, aspect ratio and stacking policy agree.
    fn validate(&self) -> Result<(), String> {
        if !self.supported {
            if !self.permitted_spans.is_empty()
                || self.min_diameter_nm.is_some()
                || self.max_diameter_nm.is_some()
                || self.min_land_diameter_nm.is_some()
                || self.min_annular_ring_nm.is_some()
                || self.max_aspect_ratio.is_some()
                || self.stacked.is_some()
                || self.staggered.is_some()
                || self.max_stacked_levels.is_some()
            {
                return Err("Unsupported microvia capability must not declare spans, dimensions or policies.".into());
            }
            return Ok(());
        }
        validate_spans("Microvia", &self.permitted_spans)?;
        let Some(min_diameter) = self.min_diameter_nm else {
            return Err("Supported microvia capability requires min_diameter_nm.".into());
        };
        let Some(min_land) = self.min_land_diameter_nm else {
            return Err("Supported microvia capability requires min_land_diameter_nm.".into());
        };
        let Some(aspect_ratio) = self.max_aspect_ratio.as_deref() else {
            return Err("Supported microvia capability requires max_aspect_ratio.".into());
        };
        validate_range("Microvia minimum diameter", min_diameter, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Microvia maximum diameter", self.max_diameter_nm, 1, MAX_DIMENSION_NM)?;
        if let Some(max_diameter) = self.max_diameter_nm
            && max_diameter < min_diameter
        {
            return Err("Microvia maximum diameter must be at least its minimum diameter.".into());
        }
        validate_range("Microvia minimum land diameter", min_land, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Microvia minimum annular ring", self.min_annular_ring_nm, 0, MAX_DIMENSION_NM)?;
        if min_land <= min_diameter {
            return Err("Microvia minimum land diameter must exceed its minimum diameter.".into());
        }
        if let Some(ring) = self.min_annular_ring_nm
            && min_land < min_diameter.saturating_add(2 * ring)
        {
            return Err("Microvia minimum land diameter must accommodate minimum diameter plus twice the annular ring.".into());
        }
        validate_aspect_ratio("Microvia maximum aspect ratio", aspect_ratio)?;
        if let Some(levels) = self.max_stacked_levels {
            if !(1..=MAX_MICROVIA_STACK_LEVELS).contains(&levels) {
                return Err(format!("Microvia max_stacked_levels must be from 1 to {MAX_MICROVIA_STACK_LEVELS}."));
            }
            if self.stacked == Some(ConstructionPolicy::Prohibited) && levels > 1 {
                return Err("Microvia max_stacked_levels above 1 conflicts with prohibited stacking.".into());
            }
            if self.stacked == Some(ConstructionPolicy::Allowed) && levels == 1 {
                return Err("Microvia stacking marked allowed requires max_stacked_levels of at least 2.".into());
            }
        }
        Ok(())
    }
}

/// Process via capability declarations. Any omitted kind remains unspecified, never permitted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViaCapabilities {
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub through: Option<ThroughViaCapability>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub blind_buried: Option<BlindBuriedViaCapability>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub microvia: Option<MicroviaCapability>,
}

impl ViaCapabilities {
    /// Validate every declared via capability group independently.
    fn validate(&self) -> Result<(), String> {
        if let Some(through) = &self.through {
            through.validate()?;
        }
        if let Some(blind_buried) = &self.blind_buried {
            blind_buried.validate()?;
        }
        if let Some(microvia) = &self.microvia {
            microvia.validate()?;
        }
        Ok(())
    }
}

/// Process silkscreen printing limits in whole nanometres.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SilkscreenConstraints {
    /// Minimum printable character height.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_text_height_nm: Option<i64>,
    /// Minimum printable line or stroke width; at most half the minimum text height when both exist.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_stroke_width_nm: Option<i64>,
    /// Minimum clearance from exposed pads or solder-mask openings; zero is distinct from unset.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_pad_or_mask_clearance_nm: Option<i64>,
}

impl SilkscreenConstraints {
    /// Validate silkscreen print dimensions without allowing stroke width to swallow glyph interiors.
    fn validate(&self) -> Result<(), String> {
        validate_optional_range("Minimum silkscreen text height", self.min_text_height_nm, 1, MAX_SILKSCREEN_NM)?;
        validate_optional_range("Minimum silkscreen stroke width", self.min_stroke_width_nm, 1, MAX_SILKSCREEN_NM)?;
        validate_optional_range("Minimum silkscreen pad/mask clearance", self.min_pad_or_mask_clearance_nm, 0, MAX_SILKSCREEN_NM)?;
        if let (Some(height), Some(stroke)) = (self.min_text_height_nm, self.min_stroke_width_nm)
            && stroke > height / 2
        {
            return Err("Minimum silkscreen stroke width must be at most half the minimum text height.".into());
        }
        Ok(())
    }
}

/// Grouped fabrication capability constraints. Omitted groups remain unspecified.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConstraints {
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub copper: Option<CopperConstraints>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub holes: Option<HoleConstraints>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub via_capabilities: Option<ViaCapabilities>,
    #[serde(default, deserialize_with = "present_keyed", skip_serializing_if = "Option::is_none")]
    pub silkscreen: Option<SilkscreenConstraints>,
}

impl ProfileConstraints {
    /// Validate every specified constraint group.
    fn validate(&self) -> Result<(), String> {
        if let Some(copper) = &self.copper {
            copper.validate()?;
        }
        if let Some(holes) = &self.holes {
            holes.validate()?;
        }
        if let Some(via_capabilities) = &self.via_capabilities {
            via_capabilities.validate()?;
        }
        if let Some(silkscreen) = &self.silkscreen {
            silkscreen.validate()?;
        }
        Ok(())
    }
}

/// One self-contained offered stackup embedded in a fabrication profile, carrying its own
/// validated layers, strata and pinned material definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferedStackup {
    /// Stable identifier for this offered stackup within the profile.
    pub id: Uuid,
    /// Human-readable offered stackup label.
    pub name: String,
    /// Minimum offered finished board thickness when a range is specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub min_finished_thickness_nm: Option<i64>,
    /// Maximum offered finished board thickness when a range is specified.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub max_finished_thickness_nm: Option<i64>,
    /// Embedded layers, strata and pinned material catalog.
    #[serde(deserialize_with = "keyed")]
    pub setup: BoardSetup,
}

impl OfferedStackup {
    /// Validate offered stackup identity, thickness bounds, embedded setup and offline provenance.
    fn validate(&self) -> Result<(), String> {
        if self.id.is_nil() {
            return Err("Offered stackup ID must be non-nil.".into());
        }
        validate_text("Offered stackup name", &self.name, 80)?;
        validate_optional_range("Offered stackup minimum thickness", self.min_finished_thickness_nm, 1, MAX_DIMENSION_NM)?;
        validate_optional_range("Offered stackup maximum thickness", self.max_finished_thickness_nm, 1, MAX_DIMENSION_NM)?;
        if let (Some(min), Some(max)) = (self.min_finished_thickness_nm, self.max_finished_thickness_nm)
            && min > max
        {
            return Err("Offered stackup minimum thickness must not exceed maximum thickness.".into());
        }
        let _: BoardSetup = serde_json::from_value(serde_json::to_value(&self.setup).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        if let Some(finished) = self.setup.stackup().finished_thickness_nm {
            if self.min_finished_thickness_nm.is_some_and(|min| finished < min) {
                return Err("Offered stackup finished thickness is below its minimum thickness bound.".into());
            }
            if self.max_finished_thickness_nm.is_some_and(|max| finished > max) {
                return Err("Offered stackup finished thickness exceeds its maximum thickness bound.".into());
            }
        }
        for material in self.setup.materials() {
            validate_material_sources(material)?;
        }
        Ok(())
    }
}

/// A portable, versioned fabrication capability profile.
///
/// The profile is identified by `(id, revision)`, carries offline provenance and canonical units,
/// and validates every constraint and embedded stackup before adoption or export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricationProfile {
    /// Versioned portable document format identifier.
    format: String,
    /// Stable profile identity retained across revisions.
    pub id: Uuid,
    /// Positive content revision number (`>= 1`).
    pub revision: u32,
    /// Human-readable profile name.
    pub name: String,
    /// Optional fabricator metadata; never selects behavior by name.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub fabricator: Option<String>,
    /// Optional process or service tier metadata.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// ISO calendar date (`YYYY-MM-DD`) when this profile revision was authored or published.
    pub version_date: String,
    /// Offline citation for the source capability specification.
    #[serde(deserialize_with = "keyed")]
    pub provenance: Source,
    /// Explicit declaration of canonical storage units (`length: "nm"`, `ratio: "1"`).
    #[serde(deserialize_with = "keyed")]
    pub units: CanonicalUnits,
    /// Typed fabrication process limits and via capabilities.
    #[serde(deserialize_with = "keyed")]
    pub constraints: ProfileConstraints,
    /// Optional self-contained stackups referencing embedded pinned materials.
    #[serde(default, deserialize_with = "keyed_list", skip_serializing_if = "Vec::is_empty")]
    pub offered_stackups: Vec<OfferedStackup>,
}

impl FabricationProfile {
    /// Construct and validate a new fabrication profile with a fresh identity at revision 1.
    pub fn new(
        name: String,
        version_date: String,
        provenance: Source,
        constraints: ProfileConstraints,
        offered_stackups: Vec<OfferedStackup>,
    ) -> Result<Self, String> {
        let profile = Self {
            format: CURRENT_FORMAT.into(),
            id: crate::fresh_id().map_err(|e| e.to_string())?,
            revision: 1,
            name,
            fabricator: None,
            process: None,
            version_date,
            provenance,
            units: CanonicalUnits::default(),
            constraints,
            offered_stackups,
        };
        profile.validate()?;
        Ok(profile)
    }

    /// Return the wire format identifier carried by this profile.
    pub fn format(&self) -> &str {
        &self.format
    }

    /// Decode and validate a portable fabrication profile JSON document.
    ///
    /// Rejects incoming payloads or canonical exports over 1 MiB, positional records, duplicate
    /// object keys, unsupported versions or fields, non-canonical units, invalid calendar dates,
    /// local-path, credential or query-string URL locators and contradictory constraint combinations.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err(INPUT_SIZE_ERROR.into());
        }
        check_json_shape(bytes)?;
        let Keyed(profile) = serde_json::from_slice::<Keyed<Self>>(bytes).map_err(|e| e.to_string())?;
        profile.validate()?;
        Ok(profile)
    }

    /// Export this fabrication profile in canonical pretty JSON with a trailing newline.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate_fields()?;
        self.write_canonical_bounded(Vec::new())
    }

    /// Validate identity, metadata, canonical units, provenance, constraints, offered stackups
    /// and the canonical 1 MiB export bound.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields()?;
        self.write_canonical_bounded(std::io::sink())?;
        Ok(())
    }

    /// Validate all structural and domain fields prior to checking or writing canonical output.
    fn validate_fields(&self) -> Result<(), String> {
        if self.format != CURRENT_FORMAT || self.id.is_nil() || self.revision == 0 {
            return Err("Unsupported or invalid fabrication profile identity or format version.".into());
        }
        validate_text("Profile name", &self.name, 80)?;
        validate_optional_text("Profile fabricator", &self.fabricator, 80)?;
        validate_optional_text("Process tier", &self.process, 80)?;
        validate_iso_date(&self.version_date)?;
        validate_source("Profile provenance", &self.provenance)?;
        self.units.validate()?;
        self.constraints.validate()?;
        if self.offered_stackups.len() > MAX_OFFERED_STACKUPS {
            return Err(format!("Fabrication profile supports at most {MAX_OFFERED_STACKUPS} offered stackups."));
        }
        let mut stackup_ids = BTreeSet::new();
        let mut stackup_names = BTreeSet::new();
        for stackup in &self.offered_stackups {
            stackup.validate()?;
            if !stackup_ids.insert(stackup.id) {
                return Err("Offered stackup IDs must be unique within a fabrication profile.".into());
            }
            if !stackup_names.insert(stackup.name.as_str()) {
                return Err("Offered stackup names must be unique within a fabrication profile.".into());
            }
        }
        Ok(())
    }

    /// Write canonical pretty JSON with a trailing newline, failing immediately past 1 MiB.
    fn write_canonical_bounded<W: Write>(&self, inner: W) -> Result<W, String> {
        let mut writer = BoundedWriter::new(inner, MAX_PROFILE_BYTES);
        if let Err(err) = serde_json::to_writer_pretty(&mut writer, self) {
            return Err(if writer.exceeded { CANONICAL_SIZE_ERROR.into() } else { err.to_string() });
        }
        if let Err(err) = writer.write_all(b"\n") {
            return Err(if writer.exceeded { CANONICAL_SIZE_ERROR.into() } else { err.to_string() });
        }
        Ok(writer.inner)
    }
}

/// Streaming `Write` adapter that stops once written bytes would exceed `limit`.
struct BoundedWriter<W> {
    inner: W,
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl<W: Write> BoundedWriter<W> {
    /// Wrap `inner` with an inclusive byte ceiling of `limit`.
    fn new(inner: W, limit: usize) -> Self {
        Self { inner, written: 0, limit, exceeded: false }
    }
}

impl<W: Write> Write for BoundedWriter<W> {
    /// Forward `buf` unless doing so would push the cumulative byte count past `limit`.
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.checked_add(buf.len()).is_none_or(|next| next > self.limit) {
            self.exceeded = true;
            return Err(std::io::Error::other(CANONICAL_SIZE_ERROR));
        }
        let n = self.inner.write(buf)?;
        self.written += n;
        Ok(n)
    }

    /// Flush the wrapped writer.
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Convert a human-authored decimal length with an explicit unit (`nm`, `um`, `µm`, `mm`,
/// `mil`, `in`) into whole nanometres, with exact half ties rounded away from zero.
/// Bare numbers without a unit and unknown units are refused.
pub fn parse_profile_length(text: &str) -> Result<i64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Enter a length with an explicit unit such as 0.1 mm, 4 mil, 100 um or 100000 nm.".into());
    }
    let (negative, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let split = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let (number, raw_unit) = rest.split_at(split);
    let unit = raw_unit.trim();
    if unit.is_empty() {
        return Err("Profile length requires an explicit unit (nm, um, mm, mil or in).".into());
    }
    let lower = unit.to_lowercase();
    let nm_per_unit = match lower.as_str() {
        "nm" => 1,
        "um" | "µm" | "μm" => 1_000,
        "mm" => NM_PER_MM,
        "mil" | "mils" | "th" | "thou" => NM_PER_MIL,
        "in" | "\"" => 1_000 * NM_PER_MIL,
        _ => return Err(format!("Unknown length unit \"{unit}\". Use nm, um, mm, mil or in.")),
    };
    parse_scaled_nm(negative, number, nm_per_unit)
}

/// Scale an unsigned decimal exactly by a supported unit's integer nanometre factor, then
/// round once before applying the sign. Fractional precision does not enlarge the accumulator.
fn parse_scaled_nm(negative: bool, number: &str, nm_per_unit: i64) -> Result<i64, String> {
    if !number.bytes().any(|b| b.is_ascii_digit()) {
        return Err("Enter a number before the length unit.".into());
    }
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
        return Err("Enter a valid decimal number before the length unit.".into());
    }
    let outside = "Length is outside the supported nanometre range.";
    let whole_nm = if whole.is_empty() { 0 } else { whole.parse::<i64>().map_err(|_| outside)? };
    let whole_nm = whole_nm.checked_mul(nm_per_unit).ok_or(outside)?;

    // Long multiplication from the least significant fractional digit. Only the carry into
    // whole nanometres and the first decimal digit affect rounding. The carry is always less
    // than nm_per_unit, so each product is strictly below ten times the largest unit factor.
    let mut carry = 0;
    let mut first_decimal = 0;
    for byte in fraction.bytes().rev() {
        let product = i64::from(byte - b'0') * nm_per_unit + carry;
        carry = product / 10;
        first_decimal = product % 10;
    }
    let rounded_fraction = carry + i64::from(first_decimal >= 5);
    let nm = whole_nm.checked_add(rounded_fraction).filter(|&nm| nm <= MAX_LENGTH_NM).ok_or(outside)?;
    Ok(if negative { -nm } else { nm })
}

/// Validate through/blind/buried via dimensions, land-vs-hole clearance and aspect ratio.
fn validate_via_geometry(
    label: &str,
    min_drill_nm: Option<i64>,
    min_finished_hole_nm: Option<i64>,
    min_land_diameter_nm: Option<i64>,
    min_annular_ring_nm: Option<i64>,
    max_aspect_ratio: Option<&str>,
) -> Result<(), String> {
    validate_optional_range(&format!("{label} minimum drill"), min_drill_nm, 1, MAX_DIMENSION_NM)?;
    validate_optional_range(&format!("{label} minimum finished hole"), min_finished_hole_nm, 1, MAX_DIMENSION_NM)?;
    validate_optional_range(&format!("{label} minimum land diameter"), min_land_diameter_nm, 1, MAX_DIMENSION_NM)?;
    validate_optional_range(&format!("{label} minimum annular ring"), min_annular_ring_nm, 0, MAX_DIMENSION_NM)?;
    if let (Some(finished), Some(drill)) = (min_finished_hole_nm, min_drill_nm)
        && finished > drill
    {
        return Err(format!("{label} minimum finished hole must not exceed minimum tool drill."));
    }
    if let Some(land) = min_land_diameter_nm {
        for hole in [min_finished_hole_nm, min_drill_nm].into_iter().flatten() {
            if land <= hole {
                return Err(format!("{label} minimum land diameter must exceed its minimum hole diameter."));
            }
            if let Some(ring) = min_annular_ring_nm
                && land < hole.saturating_add(2 * ring)
            {
                return Err(format!("{label} minimum land diameter must accommodate hole diameter plus twice the annular ring."));
            }
        }
        if let Some(ring) = min_annular_ring_nm
            && land <= 2 * ring
        {
            return Err(format!("{label} minimum land diameter must exceed twice the minimum annular ring."));
        }
    }
    if let Some(ratio) = max_aspect_ratio {
        validate_aspect_ratio(&format!("{label} maximum aspect ratio"), ratio)?;
    }
    Ok(())
}

/// Validate a non-empty, bounded, duplicate-free list of permitted copper layer spans.
fn validate_spans(label: &str, spans: &[ViaLayerSpan]) -> Result<(), String> {
    if spans.is_empty() {
        return Err(format!("Supported {label} capability requires at least one permitted layer span."));
    }
    if spans.len() > MAX_VIA_SPANS {
        return Err(format!("{label} capability supports at most {MAX_VIA_SPANS} permitted layer spans."));
    }
    let mut seen = BTreeSet::new();
    for &span in spans {
        span.validate(label)?;
        if !seen.insert(span) {
            return Err(format!("Duplicate {label} permitted span ({}, {}).", span.start_copper_index, span.end_copper_index));
        }
    }
    Ok(())
}

/// Validate a canonical positive decimal aspect ratio in unit `"1"` within `(0, 100]`.
fn validate_aspect_ratio(field: &str, value: &str) -> Result<(), String> {
    validate_quantity(value, CANONICAL_RATIO_UNIT).map_err(|_| format!("{field} must be a canonical decimal in unit \"{CANONICAL_RATIO_UNIT}\"."))?;
    if value.starts_with('-') || value == "0" {
        return Err(format!("{field} must be greater than 0 and at most {MAX_ASPECT_RATIO_WHOLE}."));
    }
    let (whole, fraction) = value.split_once('.').map_or((value, ""), |(a, b)| (a, b));
    if whole.len() > 3 {
        return Err(format!("{field} must be greater than 0 and at most {MAX_ASPECT_RATIO_WHOLE}."));
    }
    let whole_num: u32 = whole.parse().map_err(|_| format!("{field} must be greater than 0 and at most {MAX_ASPECT_RATIO_WHOLE}."))?;
    if whole_num > MAX_ASPECT_RATIO_WHOLE || (whole_num == MAX_ASPECT_RATIO_WHOLE && !fraction.is_empty()) {
        return Err(format!("{field} must be greater than 0 and at most {MAX_ASPECT_RATIO_WHOLE}."));
    }
    Ok(())
}

/// Validate an ISO-8601 calendar date (`YYYY-MM-DD`) including exact month lengths and leap years.
fn validate_iso_date(date: &str) -> Result<(), String> {
    let Ok([y0, y1, y2, y3, b'-', m0, m1, b'-', d0, d1]) = <[u8; 10]>::try_from(date.as_bytes()) else {
        return Err("Profile version_date must use YYYY-MM-DD format.".into());
    };
    let digits = [y0, y1, y2, y3, m0, m1, d0, d1];
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err("Profile version_date must use YYYY-MM-DD digits.".into());
    }
    let year = u16::from(y0 - b'0') * 1000 + u16::from(y1 - b'0') * 100 + u16::from(y2 - b'0') * 10 + u16::from(y3 - b'0');
    let month = (m0 - b'0') * 10 + (m1 - b'0');
    let day = (d0 - b'0') * 10 + (d1 - b'0');
    if !(1900..=9999).contains(&year) || !(1..=12).contains(&month) {
        return Err("Profile version_date must be a valid calendar date from 1900-01-01 onward.".into());
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => return Err("Profile version_date has an invalid month.".into()),
    };
    if !(1..=max_day).contains(&day) {
        return Err("Profile version_date has an invalid calendar day for that month.".into());
    }
    Ok(())
}

/// Apply the portable provenance policy to a material's own source and to the source of every
/// nested property report. The exhaustive destructure makes a new material field a compile error
/// here until its provenance handling is decided.
fn validate_material_sources(material: &Material) -> Result<(), String> {
    let Material {
        id: _,
        revision: _,
        name: _,
        family: _,
        manufacturer: _,
        product: _,
        source,
        tg,
        dielectric,
        thermal_conductivity,
        cte,
        dielectric_strength,
        cti,
    } = material;
    if let Some(source) = source {
        validate_source("Material provenance", source)?;
    }
    let reports = tg
        .iter()
        .map(|report| ("Material Tg report provenance", &report.source))
        .chain(dielectric.iter().map(|report| ("Material dielectric report provenance", &report.source)))
        .chain(thermal_conductivity.iter().map(|report| ("Material thermal conductivity report provenance", &report.source)))
        .chain(cte.iter().map(|report| ("Material CTE report provenance", &report.source)))
        .chain(dielectric_strength.iter().map(|report| ("Material dielectric strength report provenance", &report.source)))
        .chain(cti.iter().map(|report| ("Material CTI report provenance", &report.source)));
    for (label, source) in reports {
        validate_source(label, source)?;
    }
    Ok(())
}

/// Validate offline provenance metadata and refuse machine-local paths, embedded URL credentials
/// or URL query strings that could carry signed authorization tokens.
fn validate_source(label: &str, source: &Source) -> Result<(), String> {
    validate_text(&format!("{label} document"), &source.document, 200)?;
    validate_optional_text(&format!("{label} revision"), &source.revision, 80)?;
    validate_optional_text(&format!("{label} locator"), &source.locator, 1024)?;
    if let Some(locator) = &source.locator {
        let lower = locator.to_ascii_lowercase();
        let is_windows_drive = matches!(locator.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic());
        let is_explicit_relative = locator == "."
            || locator == ".."
            || locator.starts_with("./")
            || locator.starts_with(".\\")
            || locator.starts_with("../")
            || locator.starts_with("..\\");
        if lower.starts_with("file:")
            || locator.starts_with('/')
            || locator.starts_with('\\')
            || locator == "~"
            || locator.starts_with("~/")
            || locator.starts_with("~\\")
            || is_explicit_relative
            || is_windows_drive
        {
            return Err(format!("{label} locator must not contain a machine-local file path."));
        }
        if let Some((_, after_scheme)) = locator.split_once("://") {
            if after_scheme.split(['/', '?', '#']).next().is_some_and(|authority| authority.contains('@')) {
                return Err(format!("{label} locator must not contain embedded credentials."));
            }
            if after_scheme.contains('?') {
                return Err(format!("{label} locator URL must not contain query parameters; use a stable citation URL without query strings."));
            }
        }
    }
    Ok(())
}

/// Validate a required nanometre dimension against its inclusive bounds.
fn validate_range(field: &str, value: i64, min: i64, max: i64) -> Result<(), String> {
    if !(min..=max).contains(&value) {
        return Err(format!("{field} must be from {min} to {max} nm."));
    }
    Ok(())
}

/// Validate an optional nanometre dimension when present.
fn validate_optional_range(field: &str, value: Option<i64>, min: i64, max: i64) -> Result<(), String> {
    if let Some(value) = value {
        validate_range(field, value, min, max)?;
    }
    Ok(())
}

/// Validate an optional single-line text field when present.
fn validate_optional_text(field: &str, value: &Option<String>, max: usize) -> Result<(), String> {
    if let Some(value) = value {
        validate_text(field, value, max)?;
    }
    Ok(())
}

/// Keep single-line authored names and provenance bounded and unambiguous.
fn validate_text(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() || value.trim() != value || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(format!("{field} requires 1 to {max} characters without surrounding whitespace or control characters."));
    }
    Ok(())
}

/// Optional fields may be omitted, but explicit null is not an authored value.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Portable records are keyed JSON objects; refuse the positional sequence a derived struct decoder
/// also accepts. Decoding the key stream directly keeps Serde's missing and unknown field checks.
fn keyed<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    struct KeyedVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for KeyedVisitor<T> {
        type Value = T;

        /// Describe the only accepted record shape.
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a keyed JSON object")
        }

        /// Decode the typed record from its keyed map.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(KeyedVisitor(std::marker::PhantomData))
}

/// An optional record may be omitted, but a present one must be a keyed object (never null or positional).
pub(crate) fn present_keyed<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    keyed(deserializer).map(Some)
}

/// Decode a list in which every record element must be a keyed object.
fn keyed_list<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Vec<T>, D::Error> {
    Vec::<Keyed<T>>::deserialize(deserializer).map(|items| items.into_iter().map(|Keyed(item)| item).collect())
}

/// A document root or list element that must be decoded through [`keyed`].
struct Keyed<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
    /// Refuse a positional encoding of the wrapped record.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        keyed(deserializer).map(Self)
    }
}

/// Check raw shape before typed validation can turn a positional record into a keyed one.
fn check_json_shape(bytes: &[u8]) -> Result<(), String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    JsonShape::Profile.deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())
}

/// Duplicate keys are refused everywhere. The shared BoardSetup types also need a raw shape
/// check here because their native reader permits positional Serde structs.
#[derive(Clone, Copy)]
enum JsonShape {
    /// Outer profile fields enforce keyed records via `Keyed` and field deserializers.
    Profile,
    /// An embedded setup value that cannot be a JSON array.
    SetupValue,
    /// A declared setup list, whose elements cannot themselves be arrays.
    SetupList,
}

impl JsonShape {
    /// Arrays inside `OfferedStackup::setup` are reserved for the named BoardSetup collections.
    /// Both `BoardSetup::layers` and `UserLayerGroup::layers` are lists; the typed reader checks
    /// their elements (layer records and UUID strings, respectively) and rejects unknown fields.
    fn field(self, key: &str) -> Self {
        if matches!(self, Self::Profile) {
            return if key == "setup" { Self::SetupValue } else { Self::Profile };
        }
        match key {
            "layers"
            | "materials"
            | "strata"
            | "layer_groups"
            | "plies"
            | "tg"
            | "dielectric"
            | "thermal_conductivity"
            | "cte"
            | "dielectric_strength"
            | "cti" => Self::SetupList,
            _ => Self::SetupValue,
        }
    }
}

impl<'de> serde::de::DeserializeSeed<'de> for JsonShape {
    type Value = ();

    /// Inspect the raw JSON value without buffering a second document tree.
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for JsonShape {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    /// Walk declared lists; inside a setup, refuse arrays standing in for records.
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let element = match self {
            Self::Profile => Self::Profile,
            Self::SetupList => Self::SetupValue,
            Self::SetupValue => {
                return Err(serde::de::Error::custom("Expected a keyed JSON object, not a positional array, in offered stackup setup."));
            }
        };
        while seq.next_element_seed(element)?.is_some() {}
        Ok(())
    }

    /// Refuse the first key repeated within this object, then check each value recursively.
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let shape = self.field(&key);
            if !seen.insert(key.clone()) {
                return Err(serde::de::Error::custom(format!("Duplicate JSON key \"{key}\".")));
            }
            map.next_value_seed(shape)?;
        }
        Ok(())
    }
}
