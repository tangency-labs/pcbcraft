//! Authored footprint and pad process intent, resolved independently for each pad.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::{definition::MAX_OFFSET_NM, view::BoardView, zones};

/// Optional zone connection overrides shared by a footprint or applied to one physical pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub clearance_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub zone_connection: Option<Connection>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_spoke_width_nm: Option<i64>,
    /// Pad-relative orientation before the footprint is placed, in millidegrees.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub thermal_spoke_angle_mdeg: Option<u32>,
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
            && self.thermal_spoke_angle_mdeg.is_none_or(|angle| angle < 360_000)
            && self.clearance_nm.is_none_or(|value| (0..=MAX_OFFSET_NM).contains(&value))
            && [self.thermal_gap_nm, self.thermal_spoke_width_nm].into_iter().flatten().all(|value| (1..=MAX_OFFSET_NM).contains(&value))
    }

    /// An explicit pad value wins independently for each setting.
    pub fn inherit(self, footprint: Self) -> Self {
        Self {
            clearance_nm: self.clearance_nm.or(footprint.clearance_nm),
            zone_connection: self.zone_connection.or(footprint.zone_connection),
            thermal_gap_nm: self.thermal_gap_nm.or(footprint.thermal_gap_nm),
            thermal_spoke_width_nm: self.thermal_spoke_width_nm.or(footprint.thermal_spoke_width_nm),
            thermal_spoke_angle_mdeg: self.thermal_spoke_angle_mdeg.or(footprint.thermal_spoke_angle_mdeg),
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

/// Index only pads with authored process intent so ordinary copper objects stay cheap to prepare.
pub(super) fn projected(view: BoardView<'_>, includes: impl Fn(Process) -> bool + Copy) -> BTreeMap<String, (Process, bool)> {
    let board = &view.project().board;
    if !board
        .definitions
        .values()
        .any(|definition| definition.process.is_some_and(includes) || definition.pads.iter().any(|pad| pad.process.is_some_and(includes)))
    {
        return BTreeMap::new();
    }
    board
        .footprints()
        .iter()
        .filter_map(|footprint| Some((footprint, board.definition_for(footprint)?)))
        .flat_map(|(footprint, definition)| {
            definition.pads.iter().filter_map(move |default_pad| {
                let mut process = default_pad.process.unwrap_or_default().inherit(definition.process.unwrap_or_default());
                (process != Process::default() && includes(process)).then(|| {
                    let pad = footprint.pad_overrides.get(&default_pad.number).unwrap_or(default_pad);
                    process.thermal_spoke_angle_mdeg = process.thermal_spoke_angle_mdeg.map(|angle| {
                        let local = i32::from(pad.rotation) * 1000 + angle as i32;
                        let local = if footprint.bottom { -local } else { local };
                        (i32::from(footprint.rotation) * 1000 + local).rem_euclid(90_000) as u32
                    });
                    (format!("footprint-{}:{}", footprint.id, pad.number), (process, pad.drill_nm.is_some() || pad.plated_slot.is_some()))
                })
            })
        })
        .collect()
}
