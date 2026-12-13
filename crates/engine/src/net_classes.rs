//! Project-owned dimensional classes. Explicit sets resolve without assigning nets or editing copper.

mod commands;
mod resolve;
#[cfg(test)]
mod tests;

use crate::{Project, board::track};
pub(crate) use commands::{max_via_count_schema, parse_max_via_count, parse_set, parse_thermal, rules_schema, set_schema, thermal_schema};
pub(crate) use resolve::pair_clearance;
pub use resolve::{
    Conflict, Contribution, ContributionStatus, PairResolution, Resolution, Source, ThermalContribution, ThermalResolution, ThermalSetting,
    ViaCountContribution, ViaCountResolution,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Bound authored catalog and request work independently of schematic or board size.
pub const MAX_CLASSES: usize = 256;
/// Largest per-net maximum via count a class may author; 0 forbids vias on the net.
pub const MAX_VIA_COUNT: u32 = 1000;
/// Create a class with a fresh stable identity.
pub const CREATE: &str = "net_classes.create";
/// Replace a class's name and sparse dimensional rules, retaining its identity.
pub const UPDATE: &str = "net_classes.update";
/// Remove an unbound class, or explicitly rebind its saved intent atomically.
pub const REMOVE: &str = "net_classes.remove";
/// Inspect the catalog without preparing schematic connectivity.
pub const INSPECT: &str = "net_classes.inspect";
/// Resolve an explicit class set, or symmetric clearance between two supplied sets.
pub const RESOLVE: &str = "net_classes.resolve";

/// A supported dimensional property; every stored and command value is integer nanometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    ClearanceNm,
    MinTrackWidthNm,
    EdgeClearanceNm,
    MinAnnularRingNm,
    MinViaDiameterNm,
    MaxViaDiameterNm,
    MinViaDrillNm,
    MaxViaDrillNm,
    PreferredTrackWidthNm,
    PreferredViaDiameterNm,
    PreferredViaDrillNm,
}

impl Property {
    /// Stable vocabulary order, independent of file order and class display names.
    pub const ALL: [Self; 11] = [
        Self::ClearanceNm,
        Self::MinTrackWidthNm,
        Self::EdgeClearanceNm,
        Self::MinAnnularRingNm,
        Self::MinViaDiameterNm,
        Self::MaxViaDiameterNm,
        Self::MinViaDrillNm,
        Self::MaxViaDrillNm,
        Self::PreferredTrackWidthNm,
        Self::PreferredViaDiameterNm,
        Self::PreferredViaDrillNm,
    ];

    /// Exact JSON field name shared with board-default rules.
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
            Self::PreferredTrackWidthNm => "preferred_track_width_nm",
            Self::PreferredViaDiameterNm => "preferred_via_diameter_nm",
            Self::PreferredViaDrillNm => "preferred_via_drill_nm",
        }
    }

    /// The released dimensional vocabulary is shareable on meaningful split branches. Adding
    /// a property requires an explicit policy here; relationship constraints are not copied.
    pub fn shareable_on_split(self) -> bool {
        match self {
            Self::ClearanceNm
            | Self::MinTrackWidthNm
            | Self::EdgeClearanceNm
            | Self::MinAnnularRingNm
            | Self::MinViaDiameterNm
            | Self::MaxViaDiameterNm
            | Self::MinViaDrillNm
            | Self::MaxViaDrillNm
            | Self::PreferredTrackWidthNm
            | Self::PreferredViaDiameterNm
            | Self::PreferredViaDrillNm => true,
        }
    }

    /// Whether this property is a nonbinding route-size preference rather than a hard limit.
    pub fn is_preference(self) -> bool {
        matches!(self, Self::PreferredTrackWidthNm | Self::PreferredViaDiameterNm | Self::PreferredViaDrillNm)
    }

    /// Hard maximums intersect by taking the smallest applicable value; other limits take the largest.
    pub fn is_maximum(self) -> bool {
        matches!(self, Self::MaxViaDiameterNm | Self::MaxViaDrillNm)
    }

    /// Supported geometry range, before relationships between dimensions are evaluated.
    pub fn range(self) -> (i64, i64) {
        match self {
            Self::MinTrackWidthNm => (0, track::MAX_WIDTH_NM),
            Self::PreferredTrackWidthNm => (track::MIN_WIDTH_NM, track::MAX_WIDTH_NM),
            Self::MinViaDiameterNm | Self::MaxViaDiameterNm | Self::PreferredViaDiameterNm => {
                (track::MIN_VIA_DRILL_NM + 1, track::MAX_VIA_DIAMETER_NM)
            }
            Self::MinViaDrillNm | Self::MaxViaDrillNm | Self::PreferredViaDrillNm => (track::MIN_VIA_DRILL_NM, track::MAX_VIA_DIAMETER_NM - 1),
            _ => (0, crate::schematic::MAX_CENTER_NM),
        }
    }

    /// Read the corresponding released fallback or addressed board default without JSON conversion.
    pub fn value(self, values: &crate::board::rules::Values) -> i64 {
        match self {
            Self::ClearanceNm => values.clearance_nm,
            Self::MinTrackWidthNm => values.min_track_width_nm,
            Self::EdgeClearanceNm => values.edge_clearance_nm,
            Self::MinAnnularRingNm => values.min_annular_ring_nm,
            Self::MinViaDiameterNm => values.min_via_diameter_nm,
            Self::MaxViaDiameterNm => values.max_via_diameter_nm,
            Self::MinViaDrillNm => values.min_via_drill_nm,
            Self::MaxViaDrillNm => values.max_via_drill_nm,
            Self::PreferredTrackWidthNm => values.preferred_track_width_nm,
            Self::PreferredViaDiameterNm => values.preferred_via_diameter_nm,
            Self::PreferredViaDrillNm => values.preferred_via_drill_nm,
        }
    }
}

/// Sparse authored intent. Omission means no opinion; zero is an explicit supported value.
pub type Rules = BTreeMap<Property, i64>;

/// Catalog format written when no class carries thermal settings.
pub const FORMAT: &str = "pcbcraft-net-classes/1";
/// Catalog format written only when at least one class carries thermal settings. It is
/// [`FORMAT`] plus the optional `thermal` object on a definition, so builds that know only
/// format 1 refuse the settings by version instead of dropping them.
pub const THERMAL_FORMAT: &str = "pcbcraft-net-classes/2";
/// Catalog format written only when at least one class sets a maximum via count. It is
/// [`THERMAL_FORMAT`] plus the optional `max_via_count` field on a definition, so earlier
/// builds refuse the limit by version instead of dropping it.
pub const VIA_COUNT_FORMAT: &str = "pcbcraft-net-classes/3";

/// Sparse class thermal intent for pads that join a zone of a net in the class. It mirrors the
/// zone's own `connection`, `thermal_gap_nm` and `spoke_width_nm` settings, which it replaces for
/// those pads; pad and footprint overrides still win. Omission means no class opinion. Spoke
/// angle is pad-relative and stays a pad or footprint setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thermal {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub connection: Option<crate::board::zones::Connection>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub spoke_width_nm: Option<i64>,
}

impl Thermal {
    /// Whether the class has no thermal opinion; such a definition omits the `thermal` field.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Refuse thermal lengths outside the range a zone accepts for the same settings, so a class
/// value can always stand in for the zone's own. An empty set is valid and means no opinion.
pub fn validate_thermal(thermal: &Thermal) -> Result<(), String> {
    let range = track::MIN_WIDTH_NM..=track::MAX_WIDTH_NM;
    for (name, value) in [("thermal_gap_nm", thermal.thermal_gap_nm), ("spoke_width_nm", thermal.spoke_width_nm)] {
        if value.is_some_and(|value| !range.contains(&value)) {
            return Err(format!("{name} must be integer nanometres from {} to {}.", range.start(), range.end()));
        }
    }
    Ok(())
}

/// Refuse maximum via counts outside the supported range. `None` means no class opinion.
pub fn validate_max_via_count(max_via_count: Option<u32>) -> Result<(), String> {
    if max_via_count.is_some_and(|count| count > MAX_VIA_COUNT) {
        return Err(format!("max_via_count must be an integer from 0 to {MAX_VIA_COUNT}."));
    }
    Ok(())
}

/// One independently revisioned rule set, addressed by UUID rather than display name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub id: Uuid,
    pub revision: u32,
    pub name: String,
    #[serde(deserialize_with = "unique_rules")]
    pub rules: Rules,
    /// Electrical values authored on this class, independent of dimensional routing rules.
    #[serde(default, skip_serializing_if = "crate::nets::intent::IntentV1::is_empty", deserialize_with = "crate::nets::intent::stored")]
    pub(crate) authored_intent: crate::nets::intent::IntentV1,
    /// Zone connection intent for pads of this class's nets; stored in [`THERMAL_FORMAT`] and newer.
    #[serde(default, skip_serializing_if = "Thermal::is_empty")]
    pub thermal: Thermal,
    /// Optional maximum number of vias allowed on each net in this class; stored only in [`VIA_COUNT_FORMAT`].
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub max_via_count: Option<u32>,
}

/// Reject repeated dimensional keys before JSON decoding can silently replace authored intent.
fn unique_rules<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Rules, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = Rules;
        /// Describe the sparse dimensional object in malformed-input diagnostics.
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("distinct supported dimensional properties")
        }
        /// Bound input and refuse duplicate properties rather than selecting the last value.
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Rules, M::Error> {
            let mut result = Rules::new();
            while let Some(property) = map.next_key::<Property>()? {
                if result.contains_key(&property) {
                    return Err(serde::de::Error::custom("Duplicate class property."));
                }
                result.insert(property, map.next_value()?);
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor)
}

/// Versioned project catalog; a project with no classes omits this record entirely.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub format: String,
    pub definitions: Vec<Definition>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self { format: FORMAT.into(), definitions: Vec::new() }
    }
}

/// Refuse unsupported lengths and internally contradictory authored intent, without applying defaults.
pub(crate) fn validate_rules(rules: &Rules) -> Result<(), String> {
    for (&property, &value) in rules {
        let (min, max) = property.range();
        if !(min..=max).contains(&value) {
            return Err(format!("{} must be integer nanometres from {min} to {max}.", property.as_str()));
        }
    }
    if !resolve::relationships(rules).is_empty() {
        return Err("Class dimensions contain contradictory bounds or preferences.".into());
    }
    Ok(())
}

/// Net-class names follow the shared catalog rule, reported as a class name.
pub(crate) fn validate_name(name: &str) -> Result<(), String> {
    crate::named_catalog::validate_name("class", name)
}

impl crate::named_catalog::Entry for Definition {
    fn id(&self) -> Uuid {
        self.id
    }
    fn revision(&self) -> u32 {
        self.revision
    }
    fn name(&self) -> &str {
        &self.name
    }
}

/// Validate a disposable class draft with the same name, sparse range and relationship rules
/// used by native commands and codecs, without allocating identity or applying board defaults.
pub fn validate_draft(name: &str, rules: &Rules) -> Result<(), String> {
    validate_name(name)?;
    validate_rules(rules)
}

impl Catalog {
    /// Authored values are optional class fields of the one current catalog vocabulary.
    pub(crate) fn has_authored_intent(&self) -> bool {
        self.definitions.iter().any(|class| !class.authored_intent.is_empty())
    }

    /// Whether any class carries thermal settings, which select [`THERMAL_FORMAT`].
    pub fn has_thermal(&self) -> bool {
        self.definitions.iter().any(|class| !class.thermal.is_empty())
    }

    /// Whether any class carries a maximum via count, which selects [`VIA_COUNT_FORMAT`].
    pub fn has_max_via_count(&self) -> bool {
        self.definitions.iter().any(|class| class.max_via_count.is_some())
    }

    /// The oldest catalog format that expresses the content: [`VIA_COUNT_FORMAT`] when any class
    /// carries a maximum via count, else [`THERMAL_FORMAT`] when any carries thermal settings,
    /// otherwise [`FORMAT`], so catalogs without newer settings keep their bytes.
    pub fn content_format(&self) -> &'static str {
        if self.has_max_via_count() {
            VIA_COUNT_FORMAT
        } else if self.has_thermal() {
            THERMAL_FORMAT
        } else {
            FORMAT
        }
    }

    /// Validate the complete bounded catalog before adoption. Duplicate IDs never overwrite
    /// records. The stored format must be the one its content selects, so each catalog has one encoding.
    pub fn validate(&self) -> Result<(), String> {
        if matches!(self.format.as_str(), FORMAT | THERMAL_FORMAT) && self.has_max_via_count() {
            return Err(format!("Class maximum via count requires {VIA_COUNT_FORMAT}."));
        }
        if self.format == FORMAT && self.has_thermal() {
            return Err(format!("Class thermal settings require {THERMAL_FORMAT}."));
        }
        if self.format == THERMAL_FORMAT && !self.has_thermal() {
            return Err(format!("Unsupported net-class format: {THERMAL_FORMAT} requires class thermal settings."));
        }
        if self.format == VIA_COUNT_FORMAT && !self.has_max_via_count() {
            return Err(format!("Unsupported net-class format: {VIA_COUNT_FORMAT} requires a class maximum via count."));
        }
        crate::named_catalog::validate(&self.format, self.content_format(), "net-class", "class", &self.definitions)?;
        self.definitions.iter().try_for_each(|class| {
            validate_rules(&class.rules).and_then(|()| validate_thermal(&class.thermal)).and_then(|()| validate_max_via_count(class.max_via_count))
        })
    }

    /// Resolve an exact class identity. Names and vector positions are never lookup authority.
    pub fn get(&self, id: Uuid) -> Option<&Definition> {
        crate::named_catalog::get(&self.definitions, id)
    }
}

impl Project {
    /// Inspect immutable project-level class intent without requiring any board or connectivity graph.
    pub fn net_classes(&self) -> &Catalog {
        &self.net_classes
    }
}
