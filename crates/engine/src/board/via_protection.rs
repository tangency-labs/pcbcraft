//! Authored via protection: whether a via is left open, tented, plugged or filled, with one
//! optional board default.
//!
//! The vocabulary follows the IPC-4761 via protection types where a single type fits. A via
//! without its own value follows the board default; a board without a default leaves the via
//! *unspecified*, which keeps the released output: solder mask covers the via on both faces and
//! the fabrication package states no requirement. Protection is fabrication intent only. It
//! never changes copper, connectivity, clearance or the drill census, so it is not a copper
//! edit and is allowed on locked vias, like test-point marks.
use super::{track::Via, view::BoardView};
use crate::{CommandError, Session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Set the protection of addressed vias, or the board default, in one undo step.
pub const SET_VIA_PROTECTION: &str = "pcb.set_via_protection";

/// How the fabricator treats one via's hole and the solder mask over it.
///
/// Stored and exchanged by its snake_case name. The order is the order of the choice lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViaProtection {
    /// No protection: the solder mask opens over the via on both faces (IPC-4761 none).
    Open,
    /// Solder mask covers the top face only; the bottom face is opened (IPC-4761 Type I-a).
    TentedTop,
    /// Solder mask covers the bottom face only; the top face is opened (IPC-4761 Type I-a).
    TentedBottom,
    /// Solder mask covers both faces (IPC-4761 Type I-b).
    Tented,
    /// Plugged from both faces and covered with solder mask (IPC-4761 Type IV-b).
    Plugged,
    /// Filled with non-conductive material and covered with solder mask (IPC-4761 Type VI-b).
    Filled,
    /// Filled, planarized and plated over (IPC-4761 Type VII), as needed for vias in pads.
    FilledCapped,
}

impl ViaProtection {
    /// Every value in choice-list order.
    pub const ALL: [Self; 7] = [Self::Open, Self::TentedTop, Self::TentedBottom, Self::Tented, Self::Plugged, Self::Filled, Self::FilledCapped];

    /// The stored and command spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::TentedTop => "tented_top",
            Self::TentedBottom => "tented_bottom",
            Self::Tented => "tented",
            Self::Plugged => "plugged",
            Self::Filled => "filled",
            Self::FilledCapped => "filled_capped",
        }
    }

    /// Parse the stored and command spelling; any other text is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.as_str() == text)
    }

    /// A short label for the Properties panel.
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::TentedTop => "Tented top",
            Self::TentedBottom => "Tented bottom",
            Self::Tented => "Tented",
            Self::Plugged => "Plugged",
            Self::Filled => "Filled",
            Self::FilledCapped => "Filled and capped",
        }
    }

    /// The IPC-4761 type, spelled as the Gerber `ViaDrill` aperture function spells it.
    pub fn ipc_4761(self) -> &'static str {
        match self {
            Self::Open => "None",
            Self::TentedTop | Self::TentedBottom => "Ia",
            Self::Tented => "Ib",
            Self::Plugged => "IVb",
            Self::Filled => "VI",
            Self::FilledCapped => "VII",
        }
    }

    /// Whether the solder mask on the `bottom` (or top) face has an opening over the via.
    /// Only open vias and the uncovered face of a one-sided tent are opened.
    pub fn opens_mask(self, bottom: bool) -> bool {
        match self {
            Self::Open => true,
            Self::TentedTop => bottom,
            Self::TentedBottom => !bottom,
            Self::Tented | Self::Plugged | Self::Filled | Self::FilledCapped => false,
        }
    }
}

/// Read a present native `protection` value. Absence means the board default; an explicit
/// null is refused so that a saved file has one spelling for each state.
pub(crate) fn stored<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<ViaProtection>, D::Error> {
    ViaProtection::deserialize(de).map(Some)
}

/// The JSON schema of a `protection` parameter: one value name, or null to clear.
pub fn schema() -> Value {
    let mut names: Vec<Value> = ViaProtection::ALL.iter().map(|value| json!(value.as_str())).collect();
    names.push(Value::Null);
    json!({ "enum": names })
}

/// Parse a present `protection` parameter: a value name, or null to clear.
///
/// # Errors
/// `InvalidParams` for a missing parameter or an unknown name, naming the accepted values.
fn parse_param(value: Option<&Value>) -> Result<Option<ViaProtection>, CommandError> {
    let refused =
        || CommandError::InvalidParams(format!("protection must be one of {} or null.", ViaProtection::ALL.map(ViaProtection::as_str).join(", ")));
    match value {
        Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => ViaProtection::parse(text).map(Some).ok_or_else(refused),
        _ => Err(refused()),
    }
}

impl BoardView<'_> {
    /// The authored board default, or `None` when vias without their own value are unspecified.
    pub fn via_protection_default(self) -> Option<ViaProtection> {
        self.project().board.via_protection
    }

    /// The protection a via is manufactured with: its own value, else the board default.
    /// `None` means unspecified: mask covers both faces and no requirement is stated.
    pub fn via_protection(self, via: &Via) -> Option<ViaProtection> {
        via.protection.or(self.project().board.via_protection)
    }

    /// Whether `via` reaches the board's front face, or its back face with `bottom`. Without a
    /// board setup every via goes through.
    pub fn via_on_face(self, via: &Via, bottom: bool) -> bool {
        let Some(setup) = self.setup() else { return true };
        let layer = if bottom { setup.copper_stack().last() } else { setup.copper_stack().next() };
        layer.is_none_or(|layer| via.reaches(layer.layer))
    }
}

impl Session {
    /// Set the protection of the addressed vias, or the board default, in one undo step.
    ///
    /// Takes exactly one of a nonempty unique `vias` list of existing via UUIDs or
    /// `board_default: true`, and a `protection` value name or null. Null returns vias to the
    /// board default, or removes the board default. A request that changes nothing leaves the
    /// revision and history unchanged. A stale revision, an unknown value, a duplicate or unknown
    /// via, or both or neither target are refused before anything changes. Locked vias accept
    /// the edit, since protection changes no copper.
    pub(crate) fn set_via_protection(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let invalid = |message: &str| CommandError::InvalidParams(message.into());
        let protection = parse_param(params.get("protection"))?;
        let board_default = match params.get("board_default") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(invalid("board_default must be a boolean.")),
        };
        match (board_default, params.get("vias")) {
            (true, None) => {
                if project.board.via_protection == protection {
                    return Ok(());
                }
                let mut next = project.clone();
                Arc::make_mut(&mut next.board).via_protection = protection;
                self.change(next)
            }
            (false, Some(value)) => {
                let ids: Vec<Uuid> = serde_json::from_value(value.clone()).map_err(|error| invalid(&format!("vias: {error}")))?;
                let unique: BTreeSet<_> = ids.iter().copied().collect();
                if ids.is_empty()
                    || unique.len() != ids.len()
                    || !ids.iter().all(|id| project.board.vias.binary_search_by_key(id, |via| via.id).is_ok())
                {
                    return Err(invalid("vias must be a nonempty list of unique existing via IDs on this board."));
                }
                if project.board.vias.iter().filter(|via| unique.contains(&via.id)).all(|via| via.protection == protection) {
                    return Ok(());
                }
                let mut next = project.clone();
                for via in Arc::make_mut(&mut next.board).vias.iter_mut().filter(|via| unique.contains(&via.id)) {
                    via.protection = protection;
                }
                self.change(next)
            }
            _ => Err(invalid("Give either a nonempty vias list or board_default: true, not both.")),
        }
    }
}

#[cfg(test)]
mod tests;
