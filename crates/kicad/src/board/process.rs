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
