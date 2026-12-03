//! Authored secondary operations on a round plated drill.

use super::{definition::MAX_OFFSET_NM, user_artwork::LocalSide, view::BoardView};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};

/// A local recess, addressed relative to the footprint's mounting face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Counterbore { side: LocalSide, diameter_nm: i64, depth_nm: i64 },
    Countersink { side: LocalSide, diameter_nm: i64, angle_mdeg: u32 },
}

impl Operation {
    fn side(self) -> LocalSide {
        match self {
            Self::Counterbore { side, .. } | Self::Countersink { side, .. } => side,
        }
    }

    fn valid_for(self, through_diameter_nm: i64) -> bool {
        let (diameter, valid_cut) = match self {
            Self::Counterbore { diameter_nm, depth_nm, .. } => (diameter_nm, (1..=MAX_OFFSET_NM).contains(&depth_nm)),
            Self::Countersink { diameter_nm, angle_mdeg, .. } => (diameter_nm, (1..180_000).contains(&angle_mdeg)),
        };
        valid_cut && ((through_diameter_nm + 1)..=MAX_OFFSET_NM).contains(&diameter)
    }
}

pub(super) fn read_operations<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Operation>, D::Error> {
    let operations = Vec::<Operation>::deserialize(de)?;
    if !(1..=2).contains(&operations.len()) {
        return Err(serde::de::Error::custom("expected one or two secondary machining operations"));
    }
    Ok(operations)
}

/// A footprint can have one operation per face. The pilot drilling must be explicitly round.
pub(super) fn valid(operations: &[Operation], through_diameter_nm: Option<i64>) -> bool {
    operations.is_empty()
        || through_diameter_nm.is_some_and(|diameter| {
            (1..MAX_OFFSET_NM).contains(&diameter)
                && operations.len() <= 2
                && (operations.len() != 2 || operations[0].side() != operations[1].side())
                && operations.iter().all(|operation| operation.valid_for(diameter))
        })
}

/// One physical recess located at an installed pad's through drill.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedRecess {
    pub center: Point,
    pub pilot_nm: i64,
    pub from_bottom: bool,
    pub operation: Operation,
}

impl ResolvedRecess {
    /// Diameter removed by the secondary tool at a depth measured from the front surface.
    /// The result is absent where only the pilot remains.
    pub fn diameter_at_depth(self, depth_nm: i64, thickness_nm: i64) -> Option<i64> {
        let depth = if self.from_bottom { thickness_nm - depth_nm } else { depth_nm };
        match self.operation {
            Operation::Counterbore { depth_nm, diameter_nm, .. } => (depth <= depth_nm).then_some(diameter_nm),
            Operation::Countersink { angle_mdeg, diameter_nm, .. } => {
                let half_angle = (f64::from(angle_mdeg) / 2_000.0).to_radians();
                let diameter = (diameter_nm as f64 - 2.0 * depth as f64 * half_angle.tan()).round() as i64;
                (diameter > self.pilot_nm).then_some(diameter)
            }
        }
    }
}

impl<'a> BoardView<'a> {
    /// Project secondary pad drills into board coordinates and resolve their physical face.
    pub fn machined_recesses(self) -> impl Iterator<Item = ResolvedRecess> + 'a {
        let board = &self.project().board;
        board.footprints().iter().flat_map(|footprint| {
            let definition = board.definition_for(footprint);
            let pads = footprint.projected_pads(definition).filter_map(|(_, center, pad)| {
                let pad = pad?;
                Some((center, pad.drill_nm?, pad.machining.as_slice()))
            });
            let holes = definition.into_iter().flat_map(|definition| {
                definition.non_plated_holes.iter().map(|hole| (footprint.point(hole.center), hole.diameter_nm, hole.machining.as_slice()))
            });
            pads.chain(holes).flat_map(move |(center, pilot_nm, machining)| {
                machining.iter().copied().map(move |operation| ResolvedRecess {
                    center,
                    pilot_nm,
                    from_bottom: footprint.bottom ^ (operation.side() == LocalSide::Opposite),
                    operation,
                })
            })
        })
    }

    /// Physical outputs must account for every authored recess before they can certify stock.
    pub fn require_post_machining_support(self) -> Result<(), String> {
        let board = &self.project().board;
        if let Some(footprint) = board.footprints().iter().find(|footprint| {
            board.definition_for(footprint).is_some_and(|definition| {
                definition.non_plated_holes.iter().any(|hole| !hole.machining.is_empty())
                    || definition.pads.iter().any(|pad| !footprint.pad_overrides.get(&pad.number).unwrap_or(pad).machining.is_empty())
            })
        }) {
            return Err(format!("Footprint {} has post-machined holes. The current physical output cannot represent these recesses.", footprint.id));
        }
        Ok(())
    }
}
