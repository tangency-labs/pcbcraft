//! Board-owned dimensions and one effective-rule resolver for GUI, MCP and geometry consumers.
use super::{track, view::BoardView};
use crate::{CommandError, Session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Largest supported hole drill or slot width, matching footprint hole geometry bounds (100 mm).
pub const MAX_HOLE_DRILL_NM: i64 = super::definition::MAX_OFFSET_NM;
/// Replace the addressed board's defaults, or remove authored defaults with explicit null.
pub const SET_RULES: &str = "pcb.set_rules";
/// Core hard dimensions inside the `pcb.set_rules` `rules` payload (version-1 contract).
pub(crate) const CORE_LIMIT_FIELDS: &[&str] = &[
    "clearance_nm",
    "min_track_width_nm",
    "edge_clearance_nm",
    "min_annular_ring_nm",
    "min_via_diameter_nm",
    "max_via_diameter_nm",
    "min_via_drill_nm",
    "max_via_drill_nm",
];
/// Per-hole-kind plated pad, plated slot, non-plated hole and non-plated slot drill limits.
pub const HOLE_DRILL_LIMIT_FIELDS: &[&str] = &[
    "min_plated_drill_nm",
    "max_plated_drill_nm",
    "min_plated_slot_width_nm",
    "max_plated_slot_width_nm",
    "min_non_plated_drill_nm",
    "max_non_plated_drill_nm",
    "min_non_plated_slot_width_nm",
    "max_non_plated_slot_width_nm",
];
/// Hard dimensions accepted as request-local diagnostic overrides.
pub const LIMIT_FIELDS: &[&str] = &[
    "clearance_nm",
    "min_track_width_nm",
    "edge_clearance_nm",
    "min_annular_ring_nm",
    "min_via_diameter_nm",
    "max_via_diameter_nm",
    "min_via_drill_nm",
    "max_via_drill_nm",
    "min_plated_drill_nm",
    "max_plated_drill_nm",
    "min_plated_slot_width_nm",
    "max_plated_slot_width_nm",
    "min_non_plated_drill_nm",
    "max_non_plated_drill_nm",
    "min_non_plated_slot_width_nm",
    "max_non_plated_slot_width_nm",
];
/// Optional drill-spacing minimums, authored through `hole_spacing` beside the complete values.
pub const HOLE_FIELDS: &[&str] = &["hole_to_hole_nm", "hole_to_copper_nm"];
/// Optional solder-mask minimums, authored through `solder_mask` beside the complete values.
pub const MASK_FIELDS: &[&str] = &["min_mask_sliver_nm"];
/// Preferred upcoming dimensions are independent of hard bounds and existing authored copper.
pub const PREFERENCE_FIELDS: &[&str] = &["preferred_track_width_nm", "preferred_via_diameter_nm", "preferred_via_drill_nm"];

/// Default upper bound for plated pad, plated slot and non-plated hole drills.
fn default_max_hole_drill_nm() -> i64 {
    MAX_HOLE_DRILL_NM
}

// Keep unextended version-1 records in their original eleven-field shape.
fn default_minimum(value: &i64) -> bool {
    *value == 0
}

fn default_maximum(value: &i64) -> bool {
    *value == MAX_HOLE_DRILL_NM
}

/// Every board-default dimensional field in stable display and inspection order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    ClearanceNm,
    MinTrackWidthNm,
    EdgeClearanceNm,
    MinAnnularRingNm,
    MinViaDiameterNm,
    MaxViaDiameterNm,
    MinViaDrillNm,
    MaxViaDrillNm,
    MinPlatedDrillNm,
    MaxPlatedDrillNm,
    MinPlatedSlotWidthNm,
    MaxPlatedSlotWidthNm,
    MinNonPlatedDrillNm,
    MaxNonPlatedDrillNm,
    MinNonPlatedSlotWidthNm,
    MaxNonPlatedSlotWidthNm,
    PreferredTrackWidthNm,
    PreferredViaDiameterNm,
    PreferredViaDrillNm,
}

impl Field {
    /// Stable vocabulary order, independent of file order and display labels.
    pub const ALL: [Self; 19] = [
        Self::ClearanceNm,
        Self::MinTrackWidthNm,
        Self::EdgeClearanceNm,
        Self::MinAnnularRingNm,
        Self::MinViaDiameterNm,
        Self::MaxViaDiameterNm,
        Self::MinViaDrillNm,
        Self::MaxViaDrillNm,
        Self::MinPlatedDrillNm,
        Self::MaxPlatedDrillNm,
        Self::MinPlatedSlotWidthNm,
        Self::MaxPlatedSlotWidthNm,
        Self::MinNonPlatedDrillNm,
        Self::MaxNonPlatedDrillNm,
        Self::MinNonPlatedSlotWidthNm,
        Self::MaxNonPlatedSlotWidthNm,
        Self::PreferredTrackWidthNm,
        Self::PreferredViaDiameterNm,
        Self::PreferredViaDrillNm,
    ];

    /// Exact JSON field name shared with persisted board rules and commands.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClearanceNm => "clearance_nm",
            Self::MinTrackWidthNm => "min_track_width_nm",
            Self::EdgeClearanceNm => "edge_clearance_nm",
            Self::MinAnnularRingNm => "min_annular_ring_nm",
            Self::MinViaDiameterNm => "min_via_diameter_nm",
            Self::MaxViaDiameterNm => "max_via_diameter_nm",
            Self::MinViaDrillNm => "min_via_drill_nm",
            Self::MaxViaDrillNm => "max_via_drill_nm",
            Self::MinPlatedDrillNm => "min_plated_drill_nm",
            Self::MaxPlatedDrillNm => "max_plated_drill_nm",
            Self::MinPlatedSlotWidthNm => "min_plated_slot_width_nm",
            Self::MaxPlatedSlotWidthNm => "max_plated_slot_width_nm",
            Self::MinNonPlatedDrillNm => "min_non_plated_drill_nm",
            Self::MaxNonPlatedDrillNm => "max_non_plated_drill_nm",
            Self::MinNonPlatedSlotWidthNm => "min_non_plated_slot_width_nm",
            Self::MaxNonPlatedSlotWidthNm => "max_non_plated_slot_width_nm",
            Self::PreferredTrackWidthNm => "preferred_track_width_nm",
            Self::PreferredViaDiameterNm => "preferred_via_diameter_nm",
            Self::PreferredViaDrillNm => "preferred_via_drill_nm",
        }
    }

    /// Whether this field is a nonbinding route-size preference rather than a hard limit.
    pub fn is_preference(self) -> bool {
        matches!(self, Self::PreferredTrackWidthNm | Self::PreferredViaDiameterNm | Self::PreferredViaDrillNm)
    }

    /// Whether this hard limit is an upper bound rather than a lower bound.
    pub fn is_maximum(self) -> bool {
        matches!(
            self,
            Self::MaxViaDiameterNm
                | Self::MaxViaDrillNm
                | Self::MaxPlatedDrillNm
                | Self::MaxPlatedSlotWidthNm
                | Self::MaxNonPlatedDrillNm
                | Self::MaxNonPlatedSlotWidthNm
        )
    }

    /// Replace the corresponding board default, without checking it.
    pub(crate) fn set_value(self, values: &mut Values, value_nm: i64) {
        let field = match self {
            Self::ClearanceNm => &mut values.clearance_nm,
            Self::MinTrackWidthNm => &mut values.min_track_width_nm,
            Self::EdgeClearanceNm => &mut values.edge_clearance_nm,
            Self::MinAnnularRingNm => &mut values.min_annular_ring_nm,
            Self::MinViaDiameterNm => &mut values.min_via_diameter_nm,
            Self::MaxViaDiameterNm => &mut values.max_via_diameter_nm,
            Self::MinViaDrillNm => &mut values.min_via_drill_nm,
            Self::MaxViaDrillNm => &mut values.max_via_drill_nm,
            Self::MinPlatedDrillNm => &mut values.min_plated_drill_nm,
            Self::MaxPlatedDrillNm => &mut values.max_plated_drill_nm,
            Self::MinPlatedSlotWidthNm => &mut values.min_plated_slot_width_nm,
            Self::MaxPlatedSlotWidthNm => &mut values.max_plated_slot_width_nm,
            Self::MinNonPlatedDrillNm => &mut values.min_non_plated_drill_nm,
            Self::MaxNonPlatedDrillNm => &mut values.max_non_plated_drill_nm,
            Self::MinNonPlatedSlotWidthNm => &mut values.min_non_plated_slot_width_nm,
            Self::MaxNonPlatedSlotWidthNm => &mut values.max_non_plated_slot_width_nm,
            Self::PreferredTrackWidthNm => &mut values.preferred_track_width_nm,
            Self::PreferredViaDiameterNm => &mut values.preferred_via_diameter_nm,
            Self::PreferredViaDrillNm => &mut values.preferred_via_drill_nm,
        };
        *field = value_nm;
    }

    /// Read the corresponding dimension from a resolved or authored `Values` record.
    pub fn value(self, values: &Values) -> i64 {
        match self {
            Self::ClearanceNm => values.clearance_nm,
            Self::MinTrackWidthNm => values.min_track_width_nm,
            Self::EdgeClearanceNm => values.edge_clearance_nm,
            Self::MinAnnularRingNm => values.min_annular_ring_nm,
            Self::MinViaDiameterNm => values.min_via_diameter_nm,
            Self::MaxViaDiameterNm => values.max_via_diameter_nm,
            Self::MinViaDrillNm => values.min_via_drill_nm,
            Self::MaxViaDrillNm => values.max_via_drill_nm,
            Self::MinPlatedDrillNm => values.min_plated_drill_nm,
            Self::MaxPlatedDrillNm => values.max_plated_drill_nm,
            Self::MinPlatedSlotWidthNm => values.min_plated_slot_width_nm,
            Self::MaxPlatedSlotWidthNm => values.max_plated_slot_width_nm,
            Self::MinNonPlatedDrillNm => values.min_non_plated_drill_nm,
            Self::MaxNonPlatedDrillNm => values.max_non_plated_drill_nm,
            Self::MinNonPlatedSlotWidthNm => values.min_non_plated_slot_width_nm,
            Self::MaxNonPlatedSlotWidthNm => values.max_non_plated_slot_width_nm,
            Self::PreferredTrackWidthNm => values.preferred_track_width_nm,
            Self::PreferredViaDiameterNm => values.preferred_via_diameter_nm,
            Self::PreferredViaDrillNm => values.preferred_via_drill_nm,
        }
    }
}

/// Integer nanometres with explicit minimum/maximum and preferred semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Values {
    /// Minimum copper spacing between different intended nets; equality passes.
    pub clearance_nm: i64,
    /// Hard minimum track width; zero disables this diagnostic.
    pub min_track_width_nm: i64,
    /// Minimum copper-to-board-outline spacing.
    pub edge_clearance_nm: i64,
    /// Minimum radial copper around each routed via drill.
    pub min_annular_ring_nm: i64,
    /// Hard lower bound on routed via outer diameter.
    pub min_via_diameter_nm: i64,
    /// Hard upper bound on routed via outer diameter.
    pub max_via_diameter_nm: i64,
    /// Hard lower bound on routed via drill diameter.
    pub min_via_drill_nm: i64,
    /// Hard upper bound on routed via drill diameter.
    pub max_via_drill_nm: i64,
    /// Hard lower bound on plated circular pad drill diameter; zero disables this diagnostic.
    #[serde(default, skip_serializing_if = "default_minimum")]
    pub min_plated_drill_nm: i64,
    /// Hard upper bound on plated circular pad drill diameter.
    #[serde(default = "default_max_hole_drill_nm", skip_serializing_if = "default_maximum")]
    pub max_plated_drill_nm: i64,
    /// Hard lower bound on plated slot finished width; zero disables this diagnostic.
    #[serde(default, skip_serializing_if = "default_minimum")]
    pub min_plated_slot_width_nm: i64,
    /// Hard upper bound on plated slot finished width.
    #[serde(default = "default_max_hole_drill_nm", skip_serializing_if = "default_maximum")]
    pub max_plated_slot_width_nm: i64,
    /// Hard lower bound on non-plated circular hole diameter; zero disables this diagnostic.
    #[serde(default, skip_serializing_if = "default_minimum")]
    pub min_non_plated_drill_nm: i64,
    /// Hard upper bound on non-plated circular hole diameter.
    #[serde(default = "default_max_hole_drill_nm", skip_serializing_if = "default_maximum")]
    pub max_non_plated_drill_nm: i64,
    /// Hard lower bound on non-plated mechanical slot finished width; zero disables this diagnostic.
    #[serde(default, skip_serializing_if = "default_minimum")]
    pub min_non_plated_slot_width_nm: i64,
    /// Hard upper bound on non-plated mechanical slot finished width.
    #[serde(default = "default_max_hole_drill_nm", skip_serializing_if = "default_maximum")]
    pub max_non_plated_slot_width_nm: i64,
    /// Initial upcoming track width, independently validated against hard limits.
    pub preferred_track_width_nm: i64,
    /// Initial upcoming via outer diameter.
    pub preferred_via_diameter_nm: i64,
    /// Initial upcoming via drill diameter, paired with the preferred outer diameter.
    pub preferred_via_drill_nm: i64,
}

impl Default for Values {
    /// Preserve released DRC tolerances and route sizes; hole bounds match supported geometry.
    fn default() -> Self {
        Self {
            clearance_nm: super::drc::DEFAULT_CLEARANCE_NM,
            min_track_width_nm: super::drc::DEFAULT_MIN_TRACK_WIDTH_NM,
            edge_clearance_nm: super::drc::DEFAULT_EDGE_CLEARANCE_NM,
            min_annular_ring_nm: super::drc::DEFAULT_MIN_ANNULAR_RING_NM,
            min_via_diameter_nm: track::MIN_VIA_DRILL_NM + 1,
            max_via_diameter_nm: track::MAX_VIA_DIAMETER_NM,
            min_via_drill_nm: track::MIN_VIA_DRILL_NM,
            max_via_drill_nm: track::MAX_VIA_DIAMETER_NM - 1,
            min_plated_drill_nm: 0,
            max_plated_drill_nm: MAX_HOLE_DRILL_NM,
            min_plated_slot_width_nm: 0,
            max_plated_slot_width_nm: MAX_HOLE_DRILL_NM,
            min_non_plated_drill_nm: 0,
            max_non_plated_drill_nm: MAX_HOLE_DRILL_NM,
            min_non_plated_slot_width_nm: 0,
            max_non_plated_slot_width_nm: MAX_HOLE_DRILL_NM,
            preferred_track_width_nm: track::DEFAULT_WIDTH_NM,
            preferred_via_diameter_nm: track::DEFAULT_VIA_DIAMETER_NM,
            preferred_via_drill_nm: track::DEFAULT_VIA_DRILL_NM,
        }
    }
}

/// Identify the exact field and supported nanometre range before checking relationships.
fn length_in_range(field: &str, value: i64, min: i64, max: i64) -> Result<(), String> {
    if !(min..=max).contains(&value) {
        return Err(format!("{field} must be from {min} to {max} nm."));
    }
    Ok(())
}

impl Values {
    /// Reject unsupported, reversed or impossible hard bounds before publishing a rule change.
    fn validate_limits(&self) -> Result<(), String> {
        for (name, value) in [
            ("Copper clearance", self.clearance_nm),
            ("Board edge clearance", self.edge_clearance_nm),
            ("Minimum annular ring", self.min_annular_ring_nm),
        ] {
            length_in_range(name, value, 0, crate::schematic::MAX_CENTER_NM)?;
        }
        for (field, value, min, max) in [
            ("Minimum track width", self.min_track_width_nm, 0, track::MAX_WIDTH_NM),
            ("Minimum via diameter", self.min_via_diameter_nm, track::MIN_VIA_DRILL_NM + 1, track::MAX_VIA_DIAMETER_NM),
            ("Maximum via diameter", self.max_via_diameter_nm, track::MIN_VIA_DRILL_NM + 1, track::MAX_VIA_DIAMETER_NM),
            ("Minimum via drill", self.min_via_drill_nm, track::MIN_VIA_DRILL_NM, track::MAX_VIA_DIAMETER_NM - 1),
            ("Maximum via drill", self.max_via_drill_nm, track::MIN_VIA_DRILL_NM, track::MAX_VIA_DIAMETER_NM - 1),
        ] {
            length_in_range(field, value, min, max)?;
        }
        self.validate_hole_limits()?;
        self.validate_via_bounds()
    }

    /// Reject reversed or impossible via bounds after tightening hard minimums.
    pub(super) fn validate_via_bounds(&self) -> Result<(), String> {
        if self.max_via_diameter_nm < self.min_via_diameter_nm {
            return Err("Maximum via diameter must be at least the minimum via diameter.".into());
        }
        if self.max_via_drill_nm < self.min_via_drill_nm {
            return Err("Maximum via drill must be at least the minimum via drill.".into());
        }
        if self.min_via_drill_nm + (2 * self.min_annular_ring_nm).max(1) > self.max_via_diameter_nm {
            return Err("Maximum via diameter must accommodate the minimum via drill plus twice the minimum annular ring.".into());
        }
        Ok(())
    }

    /// Reject an unsupported drill or slot limit, or a maximum below its minimum, for the four
    /// hole kinds. These bounds hold for saved rules and for request-local overrides alike.
    fn validate_hole_limits(&self) -> Result<(), String> {
        for (field, value, min) in [
            ("Minimum plated pad drill", self.min_plated_drill_nm, 0),
            ("Maximum plated pad drill", self.max_plated_drill_nm, 1),
            ("Minimum plated slot width", self.min_plated_slot_width_nm, 0),
            ("Maximum plated slot width", self.max_plated_slot_width_nm, 1),
            ("Minimum non-plated hole drill", self.min_non_plated_drill_nm, 0),
            ("Maximum non-plated hole drill", self.max_non_plated_drill_nm, 1),
            ("Minimum non-plated slot width", self.min_non_plated_slot_width_nm, 0),
            ("Maximum non-plated slot width", self.max_non_plated_slot_width_nm, 1),
        ] {
            length_in_range(field, value, min, MAX_HOLE_DRILL_NM)?;
        }
        if self.max_plated_drill_nm < self.min_plated_drill_nm {
            return Err("Maximum plated pad drill must be at least the minimum plated pad drill.".into());
        }
        if self.max_plated_slot_width_nm < self.min_plated_slot_width_nm {
            return Err("Maximum plated slot width must be at least the minimum plated slot width.".into());
        }
        if self.max_non_plated_drill_nm < self.min_non_plated_drill_nm {
            return Err("Maximum non-plated hole drill must be at least the minimum non-plated hole drill.".into());
        }
        if self.max_non_plated_slot_width_nm < self.min_non_plated_slot_width_nm {
            return Err("Maximum non-plated slot width must be at least the minimum non-plated slot width.".into());
        }
        Ok(())
    }

    /// Preferences must fit every hard bound. Changing rules never resizes existing copper.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_limits()?;
        self.validate_sizes(self.preferred_track_width_nm, self.preferred_via_diameter_nm, self.preferred_via_drill_nm)
    }

    /// Validate upcoming route sizes against supported geometry and the effective hard limits.
    pub fn validate_sizes(&self, width: i64, diameter: i64, drill: i64) -> Result<(), String> {
        self.validate_limits()?;
        length_in_range("Preferred track width", width, track::MIN_WIDTH_NM.max(self.min_track_width_nm), track::MAX_WIDTH_NM)?;
        length_in_range("Preferred via diameter", diameter, self.min_via_diameter_nm, self.max_via_diameter_nm)?;
        length_in_range("Preferred via drill", drill, self.min_via_drill_nm, self.max_via_drill_nm)?;
        if diameter <= drill {
            return Err("Preferred via drill must be smaller than the preferred via diameter.".into());
        }
        if diameter - drill < 2 * self.min_annular_ring_nm {
            return Err(format!(
                "Preferred via diameter must leave at least {} nm annular ring around the preferred via drill.",
                self.min_annular_ring_nm
            ));
        }
        Ok(())
    }
}

/// Optional drill-spacing minimums in integer nanometres. An unset rule is not checked, and an
/// unset field is omitted when saved, so boards that never author one keep their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoleSpacing {
    /// Minimum drill-edge to drill-edge distance between any two drilled holes, whatever
    /// their nets. Overlapping or touching holes always violate it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_length")]
    pub hole_to_hole_nm: Option<i64>,
    /// Minimum drill-edge distance to copper of another net, or of no net, on every copper
    /// layer the hole passes through.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_length")]
    pub hole_to_copper_nm: Option<i64>,
}

/// An optional length is either omitted or an integer; explicit null is refused, so a stored
/// record has one spelling for "unset".
fn present_length<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(deserializer).map(Some)
}

/// A saved `hole_spacing` is either omitted or an object; explicit null is refused.
fn present_spacing<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<HoleSpacing>, D::Error> {
    HoleSpacing::deserialize(deserializer).map(Some)
}

impl HoleSpacing {
    /// Whether neither rule is set, so nothing is checked, saved or reported.
    pub fn is_empty(&self) -> bool {
        self.hole_to_hole_nm.is_none() && self.hole_to_copper_nm.is_none()
    }

    /// Read one field by its schema name; unknown names read as unset.
    pub fn get(&self, field: &str) -> Option<i64> {
        match field {
            "hole_to_hole_nm" => self.hole_to_hole_nm,
            "hole_to_copper_nm" => self.hole_to_copper_nm,
            _ => None,
        }
    }

    /// Set one field by its schema name; unknown names change nothing.
    pub fn set(&mut self, field: &str, value: Option<i64>) {
        match field {
            "hole_to_hole_nm" => self.hole_to_hole_nm = value,
            "hole_to_copper_nm" => self.hole_to_copper_nm = value,
            _ => {}
        }
    }

    /// Each set minimum must be a board-range length; unset rules are always valid.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in [("Hole to hole", self.hole_to_hole_nm), ("Hole to copper", self.hole_to_copper_nm)] {
            if let Some(value) = value {
                length_in_range(name, value, 0, crate::schematic::MAX_CENTER_NM)?;
            }
        }
        Ok(())
    }
}

/// Optional solder-mask minimums in integer nanometres. An unset rule is not checked, and an
/// unset field is omitted when saved, so boards that never author one keep their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SolderMask {
    /// Narrowest strip of mask allowed between two plotted openings on the same mask face.
    /// Openings that overlap or touch form one opening and leave no strip to measure.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_length")]
    pub min_mask_sliver_nm: Option<i64>,
}

/// A saved `solder_mask` is either omitted or an object; explicit null is refused.
fn present_mask<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<SolderMask>, D::Error> {
    SolderMask::deserialize(deserializer).map(Some)
}

impl SolderMask {
    /// Whether no mask rule is set, so nothing is checked, saved or reported.
    pub fn is_empty(&self) -> bool {
        self.min_mask_sliver_nm.is_none()
    }

    /// Read one field by its schema name; unknown names read as unset.
    pub fn get(&self, field: &str) -> Option<i64> {
        match field {
            "min_mask_sliver_nm" => self.min_mask_sliver_nm,
            _ => None,
        }
    }

    /// Set one field by its schema name; unknown names change nothing.
    pub fn set(&mut self, field: &str, value: Option<i64>) {
        if field == "min_mask_sliver_nm" {
            self.min_mask_sliver_nm = value;
        }
    }

    /// A set minimum must be a board-range length; an unset rule is always valid.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(value) = self.min_mask_sliver_nm {
            length_in_range("Minimum solder mask sliver", value, 0, crate::schematic::MAX_CENTER_NM)?;
        }
        Ok(())
    }
}

/// Most parallel run limits one board may save.
pub const MAX_PARALLEL_RUNS: usize = 64;

/// Which tracks a parallel run limit compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParallelLayers {
    /// Both tracks on one copper layer.
    Same,
    /// Tracks on two copper layers with no other copper layer between them.
    Neighboring,
}

/// How long two nets may run side by side while their tracks are closer than a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParallelRun {
    /// The net classes of the two nets, in either order; null means any net. The nets of one
    /// differential pair are never compared with each other.
    pub classes: [Option<Uuid>; 2],
    pub layers: ParallelLayers,
    /// Distance between copper edges, seen from above. Only tracks strictly closer count.
    pub gap_nm: i64,
    /// Total length allowed per pair of nets and layer, or pair of neighbouring layers.
    pub length_nm: i64,
}

impl ParallelRun {
    /// Whether two limits check the same thing: they are equal, or name their classes in the
    /// opposite order.
    pub(crate) fn repeats(&self, other: &Self) -> bool {
        let [first, second] = other.classes;
        self == other || *self == Self { classes: [second, first], ..*other }
    }
}

/// Lengths are in the board range and the gap is above zero, so an empty limit cannot look like
/// a check; a list holds at most [`MAX_PARALLEL_RUNS`] limits without a nil class or a repeat.
pub fn validate_parallel_runs(runs: &[ParallelRun]) -> Result<(), String> {
    if runs.len() > MAX_PARALLEL_RUNS {
        return Err(format!("A board can have at most {MAX_PARALLEL_RUNS} parallel run limits."));
    }
    for (index, run) in runs.iter().enumerate() {
        length_in_range("Parallel run gap", run.gap_nm, 1, crate::schematic::MAX_CENTER_NM)?;
        length_in_range("Parallel run length", run.length_nm, 0, crate::schematic::MAX_CENTER_NM)?;
        if run.classes.iter().flatten().any(Uuid::is_nil) {
            return Err("A parallel run limit names an invalid net class.".into());
        }
        if runs[..index].iter().any(|earlier| earlier.repeats(run)) {
            return Err("Two parallel run limits are the same.".into());
        }
    }
    Ok(())
}

/// A stable board-default rule identity and explicitly versioned value vocabulary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Format 2 is used only for non-default drill or slot limits.
    pub format: String,
    /// Stable identity retained while changing this board-default record.
    pub id: Uuid,
    /// Resolved or authored dimensions; preferences never substitute for hard bounds.
    #[serde(deserialize_with = "saved_values")]
    pub values: Values,
    /// Optional drill-spacing minimums, absent unless at least one is set.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_spacing")]
    pub hole_spacing: Option<HoleSpacing>,
    /// Optional solder-mask minimums, absent unless at least one is set.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_mask")]
    pub solder_mask: Option<SolderMask>,
    /// Limits on how long nets may run side by side, absent unless there is one.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "present_runs")]
    pub parallel_runs: Vec<ParallelRun>,
}

impl Values {
    pub(crate) fn has_hole_limits(&self) -> bool {
        let defaults = Self::default();
        Field::ALL.iter().any(|field| HOLE_DRILL_LIMIT_FIELDS.contains(&field.as_str()) && field.value(self) != field.value(&defaults))
    }

    pub(crate) fn saved_format(&self) -> &'static str {
        if self.has_hole_limits() { "pcbcraft-rules/2" } else { "pcbcraft-rules/1" }
    }
}

// Check presence before serde defaults erase the difference between an absent key and
// an explicit default. Even a default-valued extension would break a format-1 reader.
pub(crate) fn saved_values<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Values, D::Error> {
    let fields: BTreeMap<String, i64> = crate::library::parts::unique_map(deserializer)?;
    let extended = HOLE_DRILL_LIMIT_FIELDS.iter().any(|name| fields.contains_key(*name));
    let values = Values::deserialize(serde::de::value::MapDeserializer::<_, D::Error>::new(fields.into_iter()))?;
    if extended && !values.has_hole_limits() {
        return Err(serde::de::Error::custom("Omit drill and slot limits when all are at their defaults."));
    }
    Ok(values)
}

/// A saved `parallel_runs` is either omitted or a nonempty list.
fn present_runs<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<ParallelRun>, D::Error> {
    let runs = Vec::deserialize(deserializer)?;
    if runs.is_empty() { Err(serde::de::Error::custom("saved parallel_runs must list at least one limit; omit it otherwise")) } else { Ok(runs) }
}

impl Settings {
    /// Whether a solder-mask minimum is set, which needs its own native board format.
    pub(crate) fn has_mask_rule(&self) -> bool {
        self.solder_mask.is_some_and(|mask| !mask.is_empty())
    }

    /// Whether a parallel run limit names `class`.
    pub(crate) fn names_class(&self, class: Uuid) -> bool {
        self.parallel_runs.iter().any(|run| run.classes.contains(&Some(class)))
    }

    /// These rules with `class` replaced in every parallel run limit, or `None` when no limit
    /// names it. Limits that come to check the same thing are kept once.
    pub(crate) fn with_class_replaced(&self, class: Uuid, replacement: Uuid) -> Option<Self> {
        self.names_class(class).then(|| {
            let mut parallel_runs: Vec<ParallelRun> = Vec::with_capacity(self.parallel_runs.len());
            for run in &self.parallel_runs {
                let classes = run.classes.map(|own| if own == Some(class) { Some(replacement) } else { own });
                let run = ParallelRun { classes, ..*run };
                if !parallel_runs.iter().any(|kept| kept.repeats(&run)) {
                    parallel_runs.push(run);
                }
            }
            Self { parallel_runs, ..self.clone() }
        })
    }

    /// Unsupported versions, nil identities, contradictory dimensions and an empty or invalid
    /// `hole_spacing` or `solder_mask` object are refused on load.
    pub fn validate(&self) -> Result<(), String> {
        if self.format != self.values.saved_format() || self.id.is_nil() {
            return Err("Unsupported board rule format or invalid rule identity.".into());
        }
        if let Some(spacing) = &self.hole_spacing {
            if spacing.is_empty() {
                return Err("Saved hole spacing must set at least one rule; omit it otherwise.".into());
            }
            spacing.validate()?;
        }
        if let Some(mask) = &self.solder_mask {
            if mask.is_empty() {
                return Err("Saved solder mask rules must set at least one rule; omit them otherwise.".into());
            }
            mask.validate()?;
        }
        validate_parallel_runs(&self.parallel_runs)?;
        self.values.validate()
    }
}

/// Provenance is explicit even when a request happens to supply the existing value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Released fallback when the board has no authored record.
    Builtin,
    /// Authored default of the addressed board, qualified by the stored rule UUID.
    Board { rule: Uuid },
    /// Diagnostic override used for this request only.
    Request,
    /// A profile entry that raised this minimum for one design check.
    FabricationProfile { profile: Uuid, revision: u32, entry: super::drc::capability::Limit },
}

/// Origin of a minimum compared with a profile, distinct from the source used for geometry.
/// Silkscreen settings belong to the board but do not have a board-rule UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComparedSource {
    Builtin,
    Board { rule: Uuid },
    Request,
    Silkscreen,
}

/// One minimum looser than the fabrication profile given to a design check. This comparison
/// does not imply that the profile supplied the limit used to check objects.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BelowProfile {
    /// The stable schema field name of the minimum, for example `clearance_nm`.
    pub field: String,
    /// The board minimum, or the diagnostic value on a board without saved rules.
    pub rule_nm: i64,
    /// Where that looser value came from.
    pub rule_source: ComparedSource,
    /// The profile's stricter minimum.
    pub profile_nm: i64,
    /// The profile that gave the stricter minimum.
    pub profile: Uuid,
    /// The revision of that profile.
    pub revision: u32,
    /// The profile entry that gave the stricter minimum.
    pub entry: super::drc::capability::Limit,
}

// Unlike stored records, inspection and DRC expose even the implicit bounds.
pub(crate) fn serialize_resolved<S: serde::Serializer>(values: &Values, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(Field::ALL.map(|field| (field.as_str(), field.value(values))))
}

/// A resolved value set and per-property sources, derived without dirtying the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Effective {
    /// Resolved or authored dimensions; preferences never substitute for hard bounds.
    #[serde(serialize_with = "serialize_resolved")]
    pub values: Values,
    /// Optional drill-spacing minimums; omitted when neither is set.
    #[serde(skip_serializing_if = "HoleSpacing::is_empty")]
    pub hole_spacing: HoleSpacing,
    /// Optional solder-mask minimums; omitted when none is set.
    #[serde(skip_serializing_if = "SolderMask::is_empty")]
    pub solder_mask: SolderMask,
    /// Limits on how long nets may run side by side; omitted when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parallel_runs: Vec<ParallelRun>,
    /// One explicit source for each typed property, keyed by its stable schema field name. An
    /// unset hole-spacing or solder-mask rule has no source.
    pub sources: BTreeMap<String, Source>,
    /// Minimums below the supplied profile, in comparison order; omitted when none are below.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub below_profile: Vec<BelowProfile>,
}

impl<'a> BoardView<'a> {
    /// Return authored intent, independently from effective values and application preferences.
    pub fn authored_rules(self) -> Option<&'a Settings> {
        self.project().board.rules.as_ref()
    }

    /// Resolve supported board defaults without allocation of identities or state changes.
    pub fn effective_rules(self) -> Effective {
        let (values, source) = self.authored_rules().map_or((Values::default(), Source::Builtin), |s| (s.values, Source::Board { rule: s.id }));
        let hole_spacing = self.authored_rules().and_then(|s| s.hole_spacing).unwrap_or_default();
        let solder_mask = self.authored_rules().and_then(|s| s.solder_mask).unwrap_or_default();
        let set_holes = HOLE_FIELDS.iter().filter(|name| hole_spacing.get(name).is_some());
        let set_mask = MASK_FIELDS.iter().filter(|name| solder_mask.get(name).is_some());
        let sources =
            LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).chain(set_holes).chain(set_mask).map(|name| ((*name).into(), source.clone())).collect();
        let parallel_runs = self.authored_rules().map_or_else(Vec::new, |s| s.parallel_runs.clone());
        Effective { values, hole_spacing, solder_mask, parallel_runs, sources, below_profile: Vec::new() }
    }

    /// Diagnostic overrides replace built-ins on legacy boards; authored hard limits may only
    /// tighten. Legacy diagnostic thresholds retain coordinate-range validation without
    /// requiring a feasible routing configuration. Drill and slot limits are always held to
    /// their supported ranges, with each maximum at least its minimum. Only an object of recognized limit fields
    /// is accepted; saved intent and upcoming preferred dimensions never change. The hole and
    /// solder-mask minimums may enable a rule the board leaves unset; a saved one may only
    /// increase.
    pub fn resolve_rules(self, params: &Value) -> Result<Effective, CommandError> {
        let overrides =
            params.as_object().ok_or_else(|| CommandError::InvalidParams("Rule overrides must be an object of hard-limit fields.".into()))?;
        if let Some(name) =
            overrides.keys().find(|name| ![LIMIT_FIELDS, HOLE_FIELDS, MASK_FIELDS].iter().any(|fields| fields.contains(&name.as_str())))
        {
            return Err(CommandError::InvalidParams(format!("Unknown rule override field: {name}")));
        }
        let mut effective = self.effective_rules();
        let mut value = json!(effective.values);
        for field in Field::ALL.into_iter().filter(|field| !field.is_preference()) {
            let name = field.as_str();
            if let Some(given) = params.get(name) {
                let n = given
                    .as_i64()
                    .filter(|n| (0..=crate::schematic::MAX_CENTER_NM).contains(n))
                    .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be integer nanometres from 0 to the board coordinate range")))?;
                let bound = field.value(&effective.values);
                if self.authored_rules().is_some() && if field.is_maximum() { n > bound } else { n < bound } {
                    return Err(CommandError::InvalidParams(format!("{name} cannot weaken an authored board limit")));
                }
                value[name] = json!(n);
                effective.sources.insert(name.into(), Source::Request);
            }
        }
        for name in HOLE_FIELDS {
            if let Some(given) = params.get(*name) {
                let n = given
                    .as_i64()
                    .filter(|n| (0..=crate::schematic::MAX_CENTER_NM).contains(n))
                    .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be integer nanometres from 0 to the board coordinate range")))?;
                if effective.hole_spacing.get(name).is_some_and(|saved| n < saved) {
                    return Err(CommandError::InvalidParams(format!("{name} cannot weaken an authored board limit")));
                }
                effective.hole_spacing.set(name, Some(n));
                effective.sources.insert((*name).into(), Source::Request);
            }
        }
        for name in MASK_FIELDS {
            if let Some(given) = params.get(*name) {
                let n = given
                    .as_i64()
                    .filter(|n| (0..=crate::schematic::MAX_CENTER_NM).contains(n))
                    .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be integer nanometres from 0 to the board coordinate range")))?;
                if effective.solder_mask.get(name).is_some_and(|saved| n < saved) {
                    return Err(CommandError::InvalidParams(format!("{name} cannot weaken an authored board limit")));
                }
                effective.solder_mask.set(name, Some(n));
                effective.sources.insert((*name).into(), Source::Request);
            }
        }
        effective.values = serde_json::from_value(value).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        // Drill and slot limits keep their saved ranges and order even without authored rules;
        // only the legacy via and copper thresholds skip the feasibility check below.
        if HOLE_DRILL_LIMIT_FIELDS.iter().any(|name| params.get(*name).is_some()) {
            effective.values.validate_hole_limits().map_err(CommandError::InvalidParams)?;
        }
        if self.authored_rules().is_some() {
            effective.values.validate_limits().map_err(CommandError::InvalidParams)?;
        }
        Ok(effective)
    }
}

/// Supported integer range schema for one named board rule field.
pub(crate) fn field_schema(name: &str) -> Value {
    let (min, max) = match name {
        "min_track_width_nm" => (0, track::MAX_WIDTH_NM),
        "preferred_track_width_nm" => (track::MIN_WIDTH_NM, track::MAX_WIDTH_NM),
        "min_via_drill_nm" | "max_via_drill_nm" | "preferred_via_drill_nm" => (track::MIN_VIA_DRILL_NM, track::MAX_VIA_DIAMETER_NM - 1),
        "min_via_diameter_nm" | "max_via_diameter_nm" | "preferred_via_diameter_nm" => (track::MIN_VIA_DRILL_NM + 1, track::MAX_VIA_DIAMETER_NM),
        "min_plated_drill_nm" | "min_plated_slot_width_nm" | "min_non_plated_drill_nm" | "min_non_plated_slot_width_nm" => (0, MAX_HOLE_DRILL_NM),
        "max_plated_drill_nm" | "max_plated_slot_width_nm" | "max_non_plated_drill_nm" | "max_non_plated_slot_width_nm" => (1, MAX_HOLE_DRILL_NM),
        _ => (0, crate::schematic::MAX_CENTER_NM),
    };
    json!({"type":"integer","minimum":min,"maximum":max})
}

/// Effective values can be passed back unchanged. Only the version-1 core is required.
pub(crate) fn schema() -> Value {
    let properties: BTreeMap<_, _> = LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).map(|name| (*name, field_schema(name))).collect();
    json!({"oneOf":[{"type":"null"},{"type":"object","properties":properties,"required":CORE_LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).collect::<Vec<_>>(),"additionalProperties":false}]})
}

pub(crate) fn command_values(value: &Value) -> Result<Values, &'static str> {
    value.as_object().ok_or("rules must be an object")?;
    serde_json::from_value(value.clone()).map_err(|_| "must contain complete board rule values")
}

/// Build a schema-strict `pcb.set_rules` parameter object from full values or reset `None`.
pub fn set_rules_params(board: Uuid, expected_revision: u64, values: Option<Values>) -> Value {
    let Some(values) = values else {
        return json!({"board": board, "expected_revision": expected_revision, "rules": null});
    };
    json!({
        "board": board,
        "expected_revision": expected_revision,
        "rules": {
            "clearance_nm": values.clearance_nm,
            "min_track_width_nm": values.min_track_width_nm,
            "edge_clearance_nm": values.edge_clearance_nm,
            "min_annular_ring_nm": values.min_annular_ring_nm,
            "min_via_diameter_nm": values.min_via_diameter_nm,
            "max_via_diameter_nm": values.max_via_diameter_nm,
            "min_via_drill_nm": values.min_via_drill_nm,
            "max_via_drill_nm": values.max_via_drill_nm,
            "preferred_track_width_nm": values.preferred_track_width_nm,
            "preferred_via_diameter_nm": values.preferred_via_diameter_nm,
            "preferred_via_drill_nm": values.preferred_via_drill_nm,
        },
        "min_plated_drill_nm": values.min_plated_drill_nm,
        "max_plated_drill_nm": values.max_plated_drill_nm,
        "min_plated_slot_width_nm": values.min_plated_slot_width_nm,
        "max_plated_slot_width_nm": values.max_plated_slot_width_nm,
        "min_non_plated_drill_nm": values.min_non_plated_drill_nm,
        "max_non_plated_drill_nm": values.max_non_plated_drill_nm,
        "min_non_plated_slot_width_nm": values.min_non_plated_slot_width_nm,
        "max_non_plated_slot_width_nm": values.max_non_plated_slot_width_nm,
    })
}

/// Optional drill-spacing minimums beside `rules`; every field is optional and an omitted one
/// is unchecked.
pub(crate) fn hole_spacing_schema() -> Value {
    let length = json!({"type":"integer","minimum":0,"maximum":crate::schematic::MAX_CENTER_NM});
    let properties: BTreeMap<_, _> = HOLE_FIELDS.iter().map(|name| (*name, length.clone())).collect();
    json!({"type":"object","properties":properties,"additionalProperties":false})
}

/// Optional solder-mask minimums beside `rules`; every field is optional and an omitted one is
/// unchecked.
pub(crate) fn solder_mask_schema() -> Value {
    let length = json!({"type":"integer","minimum":0,"maximum":crate::schematic::MAX_CENTER_NM});
    let properties: BTreeMap<_, _> = MASK_FIELDS.iter().map(|name| (*name, length.clone())).collect();
    json!({"type":"object","properties":properties,"additionalProperties":false})
}

/// Optional parallel run limits beside `rules`, as one complete list.
pub(crate) fn parallel_runs_schema() -> Value {
    let length = |minimum: i64| json!({"type":"integer","minimum":minimum,"maximum":crate::schematic::MAX_CENTER_NM});
    let class = json!({"oneOf":[{"type":"null"},{"type":"string","format":"uuid"}]});
    json!({"type":"array","maxItems":MAX_PARALLEL_RUNS,"uniqueItems":true,"items":{
        "type":"object",
        "properties":{
            "classes":{"type":"array","minItems":2,"maxItems":2,"items":class},
            "layers":{"enum":["same","neighboring"]},
            "gap_nm":length(1),
            "length_nm":length(0)
        },
        "required":["classes","layers","gap_nm","length_nm"],
        "additionalProperties":false
    }})
}

/// Read a complete list of parallel run limits for [`SET_RULES`]; an empty one removes them.
pub(crate) fn parse_parallel_runs(value: &Value) -> Result<Vec<ParallelRun>, String> {
    let runs: Vec<ParallelRun> = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    validate_parallel_runs(&runs)?;
    Ok(runs)
}

impl Session {
    /// Replace all board defaults in one revision-checked undo step, retaining an existing rule
    /// UUID. Null removes intent, including hole spacing; identical values and repeated resets
    /// do not advance history. An omitted `hole_spacing` keeps the saved drill-spacing rules,
    /// and a given one replaces both, an omitted field leaving that rule unchecked. An omitted
    /// `solder_mask` or `parallel_runs` likewise keeps the saved rules, and a given one replaces
    /// them. Every net class a given `parallel_runs` names must exist.
    pub(crate) fn set_rules(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let spacing = match params.get("hole_spacing") {
            None => None,
            Some(value) => {
                let spacing: HoleSpacing = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                spacing.validate().map_err(CommandError::InvalidParams)?;
                Some(spacing)
            }
        };
        let mask = match params.get("solder_mask") {
            None => None,
            Some(value) => {
                let mask: SolderMask = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
                mask.validate().map_err(CommandError::InvalidParams)?;
                Some(mask)
            }
        };
        let runs = params.get("parallel_runs").map(parse_parallel_runs).transpose().map_err(CommandError::InvalidParams)?;
        if let Some(missing) = runs.iter().flatten().flat_map(|run| run.classes).flatten().find(|class| project.net_classes().get(*class).is_none()) {
            return Err(CommandError::NotFound(format!("Parallel run limit names an unknown net class: {missing}")));
        }
        let next = if params["rules"].is_null() {
            if HOLE_DRILL_LIMIT_FIELDS.iter().any(|name| params.get(*name).is_some()) {
                return Err(CommandError::InvalidParams("Cannot supply hole drill limits when resetting board rules to null.".into()));
            }
            if runs.is_some_and(|runs| !runs.is_empty()) {
                return Err(CommandError::InvalidParams("Parallel run limits need board defaults; rules cannot be null.".into()));
            }
            if spacing.is_some_and(|spacing| !spacing.is_empty()) {
                return Err(CommandError::InvalidParams("Hole spacing needs board defaults; rules cannot be null.".into()));
            }
            if mask.is_some_and(|mask| !mask.is_empty()) {
                return Err(CommandError::InvalidParams("Solder mask rules need board defaults; rules cannot be null.".into()));
            }
            None
        } else {
            let mut values = command_values(&params["rules"]).map_err(|e| CommandError::InvalidParams(e.into()))?;
            for name in HOLE_DRILL_LIMIT_FIELDS {
                if let Some(given) = params.get(*name) {
                    if params["rules"].get(*name).is_some() {
                        return Err(CommandError::InvalidParams(format!("Supply {name} either in rules or at top level, not both.")));
                    }
                    let value = given.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("{name} must be integer nanometres.")))?;
                    match *name {
                        "min_plated_drill_nm" => values.min_plated_drill_nm = value,
                        "max_plated_drill_nm" => values.max_plated_drill_nm = value,
                        "min_plated_slot_width_nm" => values.min_plated_slot_width_nm = value,
                        "max_plated_slot_width_nm" => values.max_plated_slot_width_nm = value,
                        "min_non_plated_drill_nm" => values.min_non_plated_drill_nm = value,
                        "max_non_plated_drill_nm" => values.max_non_plated_drill_nm = value,
                        "min_non_plated_slot_width_nm" => values.min_non_plated_slot_width_nm = value,
                        "max_non_plated_slot_width_nm" => values.max_non_plated_slot_width_nm = value,
                        _ => {}
                    }
                }
            }
            values.validate().map_err(CommandError::InvalidParams)?;
            let saved = project.board.rules.as_ref().and_then(|settings| settings.hole_spacing);
            let hole_spacing = spacing.map_or(saved, |spacing| (!spacing.is_empty()).then_some(spacing));
            let saved_mask = project.board.rules.as_ref().and_then(|settings| settings.solder_mask);
            let solder_mask = mask.map_or(saved_mask, |mask| (!mask.is_empty()).then_some(mask));
            let parallel_runs = runs.unwrap_or_else(|| project.board.rules.as_ref().map_or_else(Vec::new, |settings| settings.parallel_runs.clone()));
            Some(Settings {
                format: values.saved_format().into(),
                id: match &project.board.rules {
                    Some(s) => s.id,
                    None => crate::fresh_id()?,
                },
                values,
                hole_spacing,
                solder_mask,
                parallel_runs,
            })
        };
        if project.board.rules == next {
            return Ok(());
        }
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.board).rules = next;
        self.change(candidate)
    }
}

#[cfg(test)]
mod tests;
