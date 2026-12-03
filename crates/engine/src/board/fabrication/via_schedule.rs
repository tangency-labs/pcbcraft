//! The via protection schedule: a fabrication note listing every via with a stated protection.
//!
//! Excellon has no per-hit protection attribute, and splitting via tools from pad tools would
//! change every existing drill file. The schedule instead lists each protected via by its
//! position and finished drill in the plated drill file's frame and units, so a fabricator can
//! match each row to a plated hit. It is written only when at least one via has a protection,
//! its own or the board default, so boards without one keep their package unchanged.
use super::{DRILL_DECIMALS, mm};
use crate::board::{origin::Frame, view::BoardView};
use std::fmt::Write as _;

/// The file-name suffix after the package's file stem.
pub(super) const SUFFIX: &str = "-Via-Protection.csv";
/// The first line of every schedule; rows follow in the same column order.
pub(super) const HEADER: &str = "x_mm,y_mm,drill_mm,diameter_mm,protection,ipc_4761_type";

/// Write one row per via whose effective protection is stated, sorted by protection and then
/// by board position and ID so repeated exports are identical. Returns `None` when no via has
/// a stated protection.
pub(super) fn schedule(view: BoardView<'_>, frame: Frame) -> Option<String> {
    let mut rows: Vec<_> =
        view.vias().iter().filter_map(|via| view.via_protection(via).map(|protection| (protection, via.at.x_nm, via.at.y_nm, via.id, via))).collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|(protection, x, y, id, _)| (*protection, *x, *y, *id));
    let mut csv = format!("{HEADER}\n");
    for (protection, .., via) in rows {
        let at = frame.to_output(via.at);
        let _ = writeln!(
            csv,
            "{},{},{},{},{},{}",
            mm(at.x_nm, DRILL_DECIMALS),
            mm(at.y_nm, DRILL_DECIMALS),
            mm(via.drill_nm, DRILL_DECIMALS),
            mm(via.diameter_nm, DRILL_DECIMALS),
            protection.as_str(),
            protection.ipc_4761()
        );
    }
    Some(csv)
}
