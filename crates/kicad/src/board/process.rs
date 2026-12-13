//! Read authored mask and paste clearances without conflating missing fields with zero.

use super::{Node, nm, optional_word};

/// Signed mask and paste adjustments. The paste ratio is a fraction of each written land dimension.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProcessClearances {
    pub mask_nm: Option<i64>,
    pub paste_nm: Option<i64>,
    pub paste_ratio: Option<f64>,
}

impl ProcessClearances {
    /// Read the default values independently of whether physical stackup details were supplied.
    pub(super) fn board_setup(node: &Node<'_>) -> Result<Self, &'static str> {
        Ok(Self {
            mask_nm: length(node, "pad_to_mask_clearance")?,
            paste_nm: length(node, "pad_to_paste_clearance")?,
            paste_ratio: ratio(node, "pad_to_paste_clearance_ratio")?,
        })
    }

    /// Read a footprint or pad override. The alternate ratio token is a footprint setting.
    pub(super) fn local(node: &Node<'_>, footprint: bool) -> Result<Self, &'static str> {
        let margin_ratio = ratio(node, "solder_paste_margin_ratio")?;
        let legacy_ratio = ratio(node, "solder_paste_ratio")?;
        if margin_ratio.is_some() && legacy_ratio.is_some() {
            return Err("solder paste ratio (written twice)");
        }
        if !footprint && legacy_ratio.is_some() {
            return Err("solder_paste_ratio (use solder_paste_margin_ratio on pads)");
        }
        Ok(Self {
            mask_nm: length(node, "solder_mask_margin")?,
            paste_nm: length(node, "solder_paste_margin")?,
            paste_ratio: margin_ratio.or(legacy_ratio),
        })
    }
}

/// Convert a signed file dimension to the bounded native length unit.
fn length(node: &Node<'_>, field: &'static str) -> Result<Option<i64>, &'static str> {
    optional_word(node, field)?.map(|word| word.parse::<f64>().ok().and_then(nm).ok_or(field)).transpose()
}

/// Keep the signed unitless ratio, rejecting non-finite input.
fn ratio(node: &Node<'_>, field: &'static str) -> Result<Option<f64>, &'static str> {
    optional_word(node, field)?.map(|word| word.parse::<f64>().ok().filter(|value| value.is_finite()).ok_or(field)).transpose()
}

/// Source-local copper and thermal policy, with absence inheriting the enclosing setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PadProcess {
    pub clearance_nm: Option<i64>,
    pub connection: Option<u8>,
    pub gap_nm: Option<i64>,
    pub spoke_width_nm: Option<i64>,
    pub spoke_angle_mdeg: Option<u32>,
}

impl PadProcess {
    /// Decode the documented footprint and pad tokens and their current aliases.
    pub(super) fn local(node: &Node<'_>) -> Result<Self, &'static str> {
        let old_connection = optional_word(node, "zone_connect")?;
        let new_connection = optional_word(node, "zone_connection")?;
        if old_connection.is_some() && new_connection.is_some() {
            return Err("zone connection (written twice)");
        }
        let connection = match old_connection.or(new_connection) {
            None | Some("-1") => None,
            Some("0") => Some(0),
            Some("1") => Some(1),
            Some("2") => Some(2),
            Some("3") => Some(3),
            _ => return Err("zone connection"),
        };
        let legacy_width = length(node, "thermal_width")?;
        let width = length(node, "thermal_bridge_width")?;
        if legacy_width.is_some() && width.is_some() {
            return Err("thermal spoke width (written twice)");
        }
        let dimension = |value: Option<i64>| match value {
            Some(1..=100_000_000) => Ok(value),
            None | Some(0) => Ok(None),
            _ => Err("thermal dimensions must be non-negative and at most 100 mm"),
        };
        let clearance_nm = match length(node, "clearance")? {
            value @ (None | Some(0..=100_000_000)) => value,
            _ => return Err("clearance must be non-negative and at most 100 mm"),
        };
        let spoke_angle_mdeg = ratio(node, "thermal_bridge_angle")?.map(|angle| crate::millidegrees(angle) as u32);
        Ok(Self {
            clearance_nm,
            connection,
            gap_nm: dimension(length(node, "thermal_gap")?)?,
            spoke_width_nm: dimension(width.or(legacy_width))?,
            spoke_angle_mdeg,
        })
    }
}
