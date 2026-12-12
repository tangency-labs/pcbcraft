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
/// Preferred upcoming dimensions are independent of hard bounds and existing authored copper.
pub const PREFERENCE_FIELDS: &[&str] = &["preferred_track_width_nm", "preferred_via_diameter_nm", "preferred_via_drill_nm"];

/// Default upper bound for plated pad, plated slot and non-plated hole drills.
fn default_max_hole_drill_nm() -> i64 {
    MAX_HOLE_DRILL_NM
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
    #[serde(default)]
    pub min_plated_drill_nm: i64,
    /// Hard upper bound on plated circular pad drill diameter.
    #[serde(default = "default_max_hole_drill_nm")]
    pub max_plated_drill_nm: i64,
    /// Hard lower bound on plated slot finished width; zero disables this diagnostic.
    #[serde(default)]
    pub min_plated_slot_width_nm: i64,
    /// Hard upper bound on plated slot finished width.
    #[serde(default = "default_max_hole_drill_nm")]
    pub max_plated_slot_width_nm: i64,
    /// Hard lower bound on non-plated circular hole diameter; zero disables this diagnostic.
    #[serde(default)]
    pub min_non_plated_drill_nm: i64,
    /// Hard upper bound on non-plated circular hole diameter.
    #[serde(default = "default_max_hole_drill_nm")]
    pub max_non_plated_drill_nm: i64,
    /// Hard lower bound on non-plated mechanical slot finished width; zero disables this diagnostic.
    #[serde(default)]
    pub min_non_plated_slot_width_nm: i64,
    /// Hard upper bound on non-plated mechanical slot finished width.
    #[serde(default = "default_max_hole_drill_nm")]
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
            ("Minimum plated pad drill", self.min_plated_drill_nm, 0, MAX_HOLE_DRILL_NM),
            ("Maximum plated pad drill", self.max_plated_drill_nm, 1, MAX_HOLE_DRILL_NM),
            ("Minimum plated slot width", self.min_plated_slot_width_nm, 0, MAX_HOLE_DRILL_NM),
            ("Maximum plated slot width", self.max_plated_slot_width_nm, 1, MAX_HOLE_DRILL_NM),
            ("Minimum non-plated hole drill", self.min_non_plated_drill_nm, 0, MAX_HOLE_DRILL_NM),
            ("Maximum non-plated hole drill", self.max_non_plated_drill_nm, 1, MAX_HOLE_DRILL_NM),
            ("Minimum non-plated slot width", self.min_non_plated_slot_width_nm, 0, MAX_HOLE_DRILL_NM),
            ("Maximum non-plated slot width", self.max_non_plated_slot_width_nm, 1, MAX_HOLE_DRILL_NM),
        ] {
            length_in_range(field, value, min, max)?;
        }
        if self.max_via_diameter_nm < self.min_via_diameter_nm {
            return Err("Maximum via diameter must be at least the minimum via diameter.".into());
        }
        if self.max_via_drill_nm < self.min_via_drill_nm {
            return Err("Maximum via drill must be at least the minimum via drill.".into());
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
        if self.min_via_drill_nm + (2 * self.min_annular_ring_nm).max(1) > self.max_via_diameter_nm {
            return Err("Maximum via diameter must accommodate the minimum via drill plus twice the minimum annular ring.".into());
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

/// A stable board-default rule identity and explicitly versioned value vocabulary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Supported vocabulary, currently pcbcraft-rules/1.
    pub format: String,
    /// Stable identity retained while changing this board-default record.
    pub id: Uuid,
    /// Resolved or authored dimensions; preferences never substitute for hard bounds.
    pub values: Values,
    /// Optional drill-spacing minimums, absent unless at least one is set.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_spacing")]
    pub hole_spacing: Option<HoleSpacing>,
}
impl Settings {
    /// Unsupported versions, nil identities, contradictory dimensions and an empty or invalid
    /// `hole_spacing` object are refused on load.
    pub fn validate(&self) -> Result<(), String> {
        if self.format != "pcbcraft-rules/1" || self.id.is_nil() {
            return Err("Unsupported board rule format or invalid rule identity.".into());
        }
        if let Some(spacing) = &self.hole_spacing {
            if spacing.is_empty() {
                return Err("Saved hole spacing must set at least one rule; omit it otherwise.".into());
            }
            spacing.validate()?;
        }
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
}

/// A resolved value set and per-property sources, derived without dirtying the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Effective {
    /// Resolved or authored dimensions; preferences never substitute for hard bounds.
    pub values: Values,
    /// Optional drill-spacing minimums; omitted when neither is set.
    #[serde(skip_serializing_if = "HoleSpacing::is_empty")]
    pub hole_spacing: HoleSpacing,
    /// One explicit source for each typed property, keyed by its stable schema field name. An
    /// unset hole-spacing rule has no source.
    pub sources: BTreeMap<String, Source>,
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
        let set_holes = HOLE_FIELDS.iter().filter(|name| hole_spacing.get(name).is_some());
        let sources = LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).chain(set_holes).map(|name| ((*name).into(), source.clone())).collect();
        Effective { values, hole_spacing, sources }
    }

    /// Diagnostic overrides replace built-ins on legacy boards; authored hard limits may only
    /// tighten. Legacy diagnostic thresholds retain coordinate-range validation without
    /// requiring a feasible routing configuration. Only an object of recognized limit fields
    /// is accepted; saved intent and upcoming preferred dimensions never change. The hole
    /// minimums may enable a rule the board leaves unset; a saved one may only increase.
    pub fn resolve_rules(self, params: &Value) -> Result<Effective, CommandError> {
        let overrides =
            params.as_object().ok_or_else(|| CommandError::InvalidParams("Rule overrides must be an object of hard-limit fields.".into()))?;
        if let Some(name) = overrides.keys().find(|name| !LIMIT_FIELDS.contains(&name.as_str()) && !HOLE_FIELDS.contains(&name.as_str())) {
            return Err(CommandError::InvalidParams(format!("Unknown rule override field: {name}")));
        }
        let mut effective = self.effective_rules();
        let mut value = json!(effective.values);
        for name in LIMIT_FIELDS {
            if let Some(given) = params.get(*name) {
                let n = given
                    .as_i64()
                    .filter(|n| (0..=crate::schematic::MAX_CENTER_NM).contains(n))
                    .ok_or_else(|| CommandError::InvalidParams(format!("{name} must be integer nanometres from 0 to the board coordinate range")))?;
                let bound = value[*name].as_i64().ok_or_else(|| CommandError::InvalidParams("Invalid rule value".into()))?;
                if self.authored_rules().is_some() && if name.starts_with("max_") { n > bound } else { n < bound } {
                    return Err(CommandError::InvalidParams(format!("{name} cannot weaken an authored board limit")));
                }
                value[*name] = json!(n);
                effective.sources.insert((*name).into(), Source::Request);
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
        effective.values = serde_json::from_value(value).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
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

/// The shared catalog accepts the version-1 core values or explicit null to restore built-in
/// behavior; optional per-hole-kind drill limits are supplied as top-level command parameters.
pub(crate) fn schema() -> Value {
    let properties: BTreeMap<_, _> = CORE_LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).map(|name| (*name, field_schema(name))).collect();
    json!({"oneOf":[{"type":"null"},{"type":"object","properties":properties,"required":CORE_LIMIT_FIELDS.iter().chain(PREFERENCE_FIELDS).collect::<Vec<_>>(),"additionalProperties":false}]})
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

impl Session {
    /// Replace all board defaults in one revision-checked undo step, retaining an existing rule
    /// UUID. Null removes intent, including hole spacing; identical values and repeated resets
    /// do not advance history. An omitted `hole_spacing` keeps the saved drill-spacing rules,
    /// and a given one replaces both, an omitted field leaving that rule unchecked.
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
        let next = if params["rules"].is_null() {
            if HOLE_DRILL_LIMIT_FIELDS.iter().any(|name| params.get(*name).is_some()) {
                return Err(CommandError::InvalidParams("Cannot supply hole drill limits when resetting board rules to null.".into()));
            }
            if spacing.is_some_and(|spacing| !spacing.is_empty()) {
                return Err(CommandError::InvalidParams("Hole spacing needs board defaults; rules cannot be null.".into()));
            }
            None
        } else {
            let mut values: Values = serde_json::from_value(params["rules"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
            let rules_obj = params["rules"].as_object();
            for name in HOLE_DRILL_LIMIT_FIELDS {
                if let Some(given) = params.get(*name) {
                    if rules_obj.is_some_and(|obj| obj.contains_key(*name)) {
                        return Err(CommandError::InvalidParams(format!("Specify {name} either in rules or at top level, not both.")));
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
            Some(Settings {
                format: "pcbcraft-rules/1".into(),
                id: match &project.board.rules {
                    Some(s) => s.id,
                    None => crate::fresh_id()?,
                },
                values,
                hole_spacing,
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
