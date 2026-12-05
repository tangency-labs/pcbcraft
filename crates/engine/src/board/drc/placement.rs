//! Placement checks for one footprint where it stands: courtyard overlaps with other
//! placements on its side, footprint rule areas and the board outline. They use the same
//! courtyard decisions as DRC, so a spot that passes here adds no courtyard finding there.
use super::{BoardView, CopperKeepouts, Findings, courtyard::Courtyard, edge_gap};
use crate::board::view::FootprintView;

/// Bounds `[min_x, min_y, max_x, max_y]` of the placement's courtyard graphics on its side, in
/// board nanometers, or `None` when the footprint has no courtyard.
pub(crate) fn courtyard_bounds(footprint: &FootprintView<'_>) -> Option<[i64; 4]> {
    Courtyard::capture(footprint).map(|courtyard| courtyard.bounds())
}

/// How a footprint names itself in a refusal: its reference and stable ID, or the ID alone.
fn label(footprint: &FootprintView<'_>) -> String {
    if footprint.reference.is_empty() { footprint.id.clone() } else { format!("{} ({})", footprint.reference, footprint.id) }
}

impl BoardView<'_> {
    /// Why the placement `footprint` conflicts with the board as it stands, in a stable order:
    /// same-side courtyard overlaps with other placements (in board order), footprint rule areas
    /// its courtyard enters, then a courtyard that leaves the closed board outline. Touching
    /// courtyards pass, as in DRC. Empty when nothing conflicts, when the footprint has no
    /// courtyard, or for an unknown ID. The outline is checked only when a closed outline
    /// resolves without a cut-out error; rule areas only when they resolve.
    pub(crate) fn placement_conflicts(self, footprint: &str) -> Vec<String> {
        let Some(target) = self.footprint(footprint) else { return Vec::new() };
        let Some(courtyard) = Courtyard::capture(&target) else { return Vec::new() };
        let mut reasons: Vec<String> = self
            .footprints()
            .filter(|other| other.id != target.id)
            .filter(|other| Courtyard::capture(other).is_some_and(|theirs| courtyard.overlap(&theirs).is_some()))
            .map(|other| format!("courtyard overlaps {}", label(&other)))
            .collect();
        if let Ok(keepouts) = CopperKeepouts::new(self) {
            let mut found = Findings::default();
            courtyard.check_rule_areas(self, &keepouts, &mut found);
            reasons.extend(found.listed.into_values().map(|violation| violation.message.trim_end_matches('.').to_owned()));
        }
        let outline = self.outline_edges();
        if !outline.polygons.is_empty()
            && outline.cutout_error.is_none()
            && courtyard.contours().iter().any(|contour| !outline.contains(contour) || edge_gap(&outline.edges, contour).1)
        {
            reasons.push("courtyard leaves the board".to_owned());
        }
        reasons
    }
}
