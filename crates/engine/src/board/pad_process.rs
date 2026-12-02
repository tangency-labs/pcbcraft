//! Authored footprint and pad process intent, resolved independently for each pad.

use serde::{Deserialize, Serialize};

use super::{definition::MAX_OFFSET_NM, zones};

/// Optional zone connection overrides shared by a footprint or applied to one physical pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub zone_connection: Option<Connection>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_spoke_width_nm: Option<i64>,
}

/// A connection mode independent from the layer a pad is placed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    Solid,
    Thermal,
    None,
    ThermalThroughHole,
}

impl Process {
    /// Require nonempty, bounded overrides before storing process intent.
    pub(super) fn valid(self) -> bool {
        self != Self::default()
            && [self.thermal_gap_nm, self.thermal_spoke_width_nm].into_iter().flatten().all(|value| (1..=MAX_OFFSET_NM).contains(&value))
    }

    /// An explicit pad value wins independently for each setting.
    pub fn inherit(self, footprint: Self) -> Self {
        Self {
            zone_connection: self.zone_connection.or(footprint.zone_connection),
            thermal_gap_nm: self.thermal_gap_nm.or(footprint.thermal_gap_nm),
            thermal_spoke_width_nm: self.thermal_spoke_width_nm.or(footprint.thermal_spoke_width_nm),
        }
    }

    /// Resolve the exact policy for a pad in a zone after footprint inheritance.
    pub(super) fn resolve(self, zone: &zones::Options, through_hole: bool) -> (zones::Connection, i64, i64) {
        let connection = match self.zone_connection {
            Some(Connection::Solid) => zones::Connection::Solid,
            Some(Connection::Thermal) => zones::Connection::Thermal,
            Some(Connection::None) => zones::Connection::None,
            Some(Connection::ThermalThroughHole) if through_hole => zones::Connection::Thermal,
            Some(Connection::ThermalThroughHole) => zones::Connection::Solid,
            None => zone.connection,
        };
        (connection, self.thermal_gap_nm.unwrap_or(zone.thermal_gap_nm), self.thermal_spoke_width_nm.unwrap_or(zone.spoke_width_nm))
    }
}
