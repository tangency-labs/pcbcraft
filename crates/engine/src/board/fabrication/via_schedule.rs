//! The via protection schedule: a fabrication note listing every via with a stated protection.
//!
//! Excellon has no per-hit protection attribute, and splitting via tools from pad tools would
//! change every existing drill file. The schedule instead lists each protected via by its
//! position and finished drill in the plated drill file's frame and units, so a fabricator can
//! match each row to a plated hit. It is written only when at least one via has a protection,
//! its own or the board default, so boards without one keep their package unchanged.
use super::{DRILL_COORDINATE_DECIMALS, DRILL_DECIMALS, mm};
use crate::board::{origin::Frame, view::BoardView};
use std::{collections::BTreeMap, fmt::Write as _};

/// The file-name suffix after the package's file stem.
pub(super) const SUFFIX: &str = "-Via-Protection.csv";
/// The first line of every schedule; rows follow in the same column order.
pub(super) const HEADER: &str = "x_mm,y_mm,drill_mm,diameter_mm,protection,ipc_4761_type";

/// Write one row per via whose effective protection is stated, sorted by protection and then
/// by board position and ID so repeated exports are identical. Returns `Ok(None)` when no via
/// has a stated protection.
///
/// # Errors
/// Refuses the schedule when two listed vias write the same position, naming both vias: a
/// fabricator could not tell their rows apart and the package review would reject the second
/// row, so no row is dropped silently. Positions are written like the plated drill file's
/// coordinates, in exact nanometres, so the review matches every row to a plated hit in any
/// output frame.
pub(super) fn schedule(view: BoardView<'_>, frame: Frame, copies: &[crate::board::panel::Placement]) -> Result<Option<String>, String> {
    let mut rows: Vec<_> =
        view.vias().iter().filter_map(|via| view.via_protection(via).map(|protection| (protection, via.at.x_nm, via.at.y_nm, via.id, via))).collect();
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by_key(|(protection, x, y, id, _)| (*protection, *x, *y, *id));
    let mut written = BTreeMap::new();
    let mut csv = format!("{HEADER}\n");
    for (protection, .., via) in rows {
        for copy in copies {
            let at = frame.to_output(copy.point(via.at));
            let (x, y) = (mm(at.x_nm, DRILL_COORDINATE_DECIMALS), mm(at.y_nm, DRILL_COORDINATE_DECIMALS));
            // Exact nanometres and an integer output frame keep distinct board positions distinct,
            // and pcb.add_via refuses a second via at an occupied point. Keep the refusal for any
            // other path that leaves two protected vias coincident, rather than writing two rows the
            // review would reject.
            if let Some(other) = written.insert((x.clone(), y.clone()), via.id) {
                return Err(format!(
                    "Vias {other} and {} both write position {x},{y} mm in the via protection schedule; move one of them apart.",
                    via.id
                ));
            }
            let _ = writeln!(
                csv,
                "{x},{y},{},{},{},{}",
                mm(via.drill_nm, DRILL_DECIMALS),
                mm(via.diameter_nm, DRILL_DECIMALS),
                protection.as_str(),
                protection.ipc_4761()
            );
        }
    }
    Ok(Some(csv))
}
