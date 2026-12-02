//! Authored secondary operations on a round plated drill.

use super::{definition::MAX_OFFSET_NM, user_artwork::LocalSide, view::BoardView};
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

impl BoardView<'_> {
    /// Physical outputs must account for every authored recess before they can certify stock.
    pub fn require_post_machining_support(self) -> Result<(), String> {
        let board = &self.project().board;
        if let Some(footprint) = board.footprints().iter().find(|footprint| {
            board.definition_for(footprint).is_some_and(|definition| {
                definition.pads.iter().any(|pad| !footprint.pad_overrides.get(&pad.number).unwrap_or(pad).machining.is_empty())
            })
        }) {
            return Err(format!("Footprint {} has post-machined holes. The current physical output cannot represent these recesses.", footprint.id));
        }
        Ok(())
    }
}
