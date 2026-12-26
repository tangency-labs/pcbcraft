//! What a drilled footprint hole must hold after plating: its diameter tolerance, and whether a
//! press-fit contact is pressed into it. The same record reaches the drill files, the drill
//! chart and the manufacturing preview.

use super::definition::RectPad;
use serde::{Deserialize, Serialize};

/// Largest tolerance in either direction: 1 mm.
pub const MAX_TOLERANCE_NM: i64 = 1_000_000;

/// Allowed deviation of the finished diameter, or of the finished width of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tolerance {
    pub plus_nm: i64,
    pub minus_nm: i64,
}

/// Requirements on one finished hole beyond its nominal size. A hole without any has no record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinishedHole {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub tolerance: Option<Tolerance>,
    /// A contact is pressed into the plated hole without solder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", deserialize_with = "crate::persistence::only_true")]
    pub press_fit: bool,
}

impl FinishedHole {
    /// Check the record against the hole it belongs to.
    ///
    /// # Errors
    /// Refuses an empty record, a tolerance outside 0 to [`MAX_TOLERANCE_NM`] or zero both ways,
    /// a minus tolerance that reaches the nominal `diameter_nm`, and press-fit on a hole that is
    /// not `plated`.
    pub(crate) fn validate(self, diameter_nm: i64, plated: bool) -> Result<(), String> {
        if self == Self::default() {
            return Err("finished_hole needs a tolerance or press_fit; leave it out for an ordinary hole".into());
        }
        if self.press_fit && !plated {
            return Err("only a plated hole can be press-fit".into());
        }
        let Some(Tolerance { plus_nm, minus_nm }) = self.tolerance else { return Ok(()) };
        if ![plus_nm, minus_nm].iter().all(|value| (0..=MAX_TOLERANCE_NM).contains(value)) {
            return Err("a hole tolerance is 0 to 1 mm in each direction".into());
        }
        if plus_nm == 0 && minus_nm == 0 {
            return Err("a hole tolerance needs a plus or a minus value above 0".into());
        }
        if minus_nm >= diameter_nm {
            return Err("the minus tolerance must be smaller than the hole".into());
        }
        Ok(())
    }

    /// The requirements as a person reads them beside a hole size, such as `+0.05/−0.02 mm, press-fit`.
    pub fn describe(self) -> String {
        let tolerance = self.tolerance.map(|Tolerance { plus_nm, minus_nm }| {
            if plus_nm == minus_nm { format!("±{} mm", exact_mm(plus_nm)) } else { format!("+{}/−{} mm", exact_mm(plus_nm), exact_mm(minus_nm)) }
        });
        let press_fit = self.press_fit.then(|| "press-fit".to_owned());
        tolerance.into_iter().chain(press_fit).collect::<Vec<_>>().join(", ")
    }
}

impl RectPad {
    /// Check the pad's finished-hole record against its plated drill or the width of its slot.
    ///
    /// # Errors
    /// Refuses a record on a pad without a hole, and whatever [`FinishedHole::validate`] refuses.
    pub(crate) fn validate_finished_hole(&self) -> Result<(), String> {
        let Some(hole) = self.finished_hole else { return Ok(()) };
        let size = self.drill_nm.or_else(|| self.plated_slot.map(|slot| slot.dimensions().0));
        hole.validate(size.ok_or("finished_hole needs a pad with a hole")?, true)
    }
}

/// Every digit of a length in millimeters, without trailing zeros.
pub(super) fn exact_mm(nm: i64) -> String {
    let text = super::fabrication::mm(nm, 6);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests;
