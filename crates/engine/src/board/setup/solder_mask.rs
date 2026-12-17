//! Front and back solder mask recorded as surface dielectric entries of the physical stackup.
//!
//! These entries describe the coating's electrical construction for calculations that read the
//! stackup. They are not mask artwork: openings, expansions and fabrication output are unchanged.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{MAX_NAME, MAX_THICKNESS_NM, present, valid_text};
use crate::board::materials::{Source, schema};

/// Largest accepted relative permittivity, in millionths (Dk 1000), matching material reports.
const MAX_DK_MILLIONTHS: u32 = 1_000_000_000;
/// Largest accepted loss tangent, in millionths (Df 1), matching material reports.
const MAX_DF_MILLIONTHS: u32 = 1_000_000;

/// One side's solder mask as a dielectric entry. Values are exact integers: `thickness_nm` is the
/// nominal finished thickness of that side's mask as stated by its source, and `dk_millionths` is the
/// relative permittivity in millionths (3,800,000 means Dk 3.8). An absent entry means the mask
/// is unknown, never zero thickness or a default Dk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SolderMask {
    /// Nominal finished mask thickness for this side, a positive whole number of nanometers.
    pub thickness_nm: i64,
    /// Relative permittivity in millionths; must be above 1 and at most 1000.
    pub dk_millionths: u32,
    /// Loss tangent in millionths, from 0 to 1; omitted when unknown.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub df_millionths: Option<u32>,
    /// Descriptive product or material label; it never resolves a material definition.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// Where the values come from. A source documents provenance and does not certify a value.
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

impl SolderMask {
    /// Refuse a nonpositive or oversized thickness, Dk at or below 1 or above 1000, Df above 1,
    /// and malformed label or source text. `side` names the entry in the error message.
    pub(super) fn validate(&self, side: &str) -> Result<(), String> {
        if !(1..=MAX_THICKNESS_NM).contains(&self.thickness_nm) {
            return Err(format!("{side} solder mask thickness must be a positive whole number of nanometers, at most 100 mm"));
        }
        if self.dk_millionths <= 1_000_000 || self.dk_millionths > MAX_DK_MILLIONTHS {
            return Err(format!("{side} solder mask Dk must be above 1 and at most 1000, in whole millionths"));
        }
        if self.df_millionths.is_some_and(|value| value > MAX_DF_MILLIONTHS) {
            return Err(format!("{side} solder mask loss tangent must be from 0 to 1, in whole millionths"));
        }
        if let Some(material) = &self.material {
            valid_text(&format!("{side} solder mask material"), material)?;
        }
        if let Some(source) = &self.source {
            source.validate()?;
        }
        Ok(())
    }
}

/// Describe one side's entry for command schemas; unknown fields and explicit nulls are refused.
pub(super) fn schema() -> Value {
    json!({"type":"object", "additionalProperties":false, "required":["thickness_nm","dk_millionths"], "properties":{
        "thickness_nm":{"type":"integer", "minimum":1, "maximum":MAX_THICKNESS_NM},
        "dk_millionths":{"type":"integer", "exclusiveMinimum":1_000_000, "maximum":MAX_DK_MILLIONTHS},
        "df_millionths":{"type":"integer", "minimum":0, "maximum":MAX_DF_MILLIONTHS},
        "material":{"type":"string", "minLength":1, "maxLength":MAX_NAME},
        "source":schema::source()
    }})
}
