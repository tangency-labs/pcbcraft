//! Placement checks for one footprint where it stands: courtyard overlaps with other
//! placements on its side, footprint rule areas and the board outline. They use DRC's courtyard
//! decisions without its rounding slack, so a spot that passes here adds no courtyard finding
//! there.
use super::{BoardView, CopperKeepouts, Findings, Outline, Restriction, courtyard::Courtyard, edge_gap};
use crate::{
    board::{geometry::Contour, view::FootprintView},
    schematic::Point,
};
use std::collections::{BTreeMap, BTreeSet};

/// Bounds `[min_x, min_y, max_x, max_y]` of the placement's courtyard graphics on its side, in
/// board nanometers, or `None` when the footprint has no courtyard.
pub(crate) fn courtyard_bounds(footprint: &FootprintView<'_>) -> Option<[i64; 4]> {
    Courtyard::capture(footprint).map(|courtyard| courtyard.bounds())
}

/// The placement's courtyard as contours in board nanometers: exact polygons, plus one rectangle
/// for graphics that can only be bounded. Empty when the footprint has no courtyard.
pub(crate) fn courtyard_contours(footprint: &FootprintView<'_>) -> Vec<Contour> {
    Courtyard::capture(footprint).map(|courtyard| courtyard.contours()).unwrap_or_default()
}

/// How a footprint names itself in a refusal: its reference and stable ID, or the ID alone.
fn label(footprint: &FootprintView<'_>) -> String {
    if footprint.reference.is_empty() { footprint.id.clone() } else { format!("{} ({})", footprint.reference, footprint.id) }
}

impl BoardView<'_> {
    /// Why the placement `footprint` conflicts with the board as it stands, in a stable order:
    /// same-side courtyard overlaps with other placements (in board order); footprint rule areas
    /// forbidding footprints that its courtyard enters; other courtyards (in board order) that
    /// its own rule areas now cover; footprint rule areas that cannot be resolved; then a spot
    /// that leaves the closed board outline. Touching courtyards pass, as in DRC; any deeper
    /// overlap conflicts, even one within DRC's rounding slack. A footprint
    /// without a courtyard is not checked for courtyard overlaps or entered rule areas; its own
    /// rule areas and unresolved areas still count, and its effective pad copper bounds
    /// ([`copper_bounds`]) stand in for the outline check (skipped when it has no pads either).
    /// The outline is checked when a closed outline exists; an outline whose footprint cut-outs
    /// or outline paths cannot be resolved refuses every spot, as it refuses all copper. Empty
    /// when nothing conflicts or for an unknown ID.
    pub(crate) fn placement_conflicts(self, footprint: &str) -> Vec<String> {
        let Some(target) = self.footprint(footprint) else { return Vec::new() };
        let courtyard = Courtyard::capture(&target);
        let others: Vec<_> =
            self.footprints().filter(|other| other.id != target.id).filter_map(|other| Some((Courtyard::capture(&other)?, label(&other)))).collect();
        let mut reasons: Vec<String> = match &courtyard {
            Some(courtyard) => others
                .iter()
                .filter(|(theirs, _)| courtyard.overlaps_strictly(theirs))
                .map(|(_, other)| format!("courtyard overlaps {other}"))
                .collect(),
            None => Vec::new(),
        };
        match CopperKeepouts::forbidding(self, &[Restriction::Footprints]) {
            Ok(keepouts) => {
                if let Some(courtyard) = &courtyard {
                    let mut found = Findings::default();
                    courtyard.check_rule_areas(self, &keepouts, &mut found);
                    reasons.extend(found.listed.into_values().map(|violation| violation.message.trim_end_matches('.').to_owned()));
                }
                // The move carries the footprint's own rule areas; only their new hits count.
                for (theirs, other) in &others {
                    let mut found = Findings::default();
                    theirs.check_rule_areas_of(self, &keepouts, Some(&target.id), &mut found);
                    reasons.extend(
                        found
                            .listed
                            .into_values()
                            .filter(|violation| violation.items.first() == Some(&target.id))
                            .map(|violation| format!("{other} would be inside this part's rule area: {}", violation.message.trim_end_matches('.'))),
                    );
                }
            }
            Err(message) => reasons.push(format!("footprint rule areas cannot be checked: {message}")),
        }
        if let Some(reason) = self.outline_conflict(&target, courtyard.as_ref(), false) {
            reasons.push(reason);
        }
        reasons
    }

    /// Index and reason for the first footprint in `footprints` (in slice order) that leaves the
    /// board's closed outline, or `None` when the board has no closed outline or every listed
    /// placement stays within it. Computes [`Self::outline_edges`] and the footprint net index
    /// once for the whole batch. Falls back to a footprint's origin when it has neither a
    /// courtyard nor pads.
    pub(crate) fn first_leaving_board_outline(self, footprints: &[String]) -> Option<(usize, String)> {
        let outline = self.outline_edges();
        if outline.cutout_error.is_none() && outline.polygons.is_empty() {
            return None;
        }
        if let Some((_, _, error)) = &outline.cutout_error {
            // As for copper, an unresolved outline leaves no spot that is known to be on the board.
            return footprints
                .iter()
                .position(|fp| self.footprint(fp).is_some())
                .map(|index| (index, format!("board outline cannot be checked: {}", error.trim_end_matches('.'))));
        }
        let requested: BTreeSet<String> = footprints.iter().cloned().collect();
        let resolved: BTreeMap<String, FootprintView<'_>> = self.footprints_for_ids(&requested).map(|fp| (fp.id.clone(), fp)).collect();
        for (index, id) in footprints.iter().enumerate() {
            let Some(target) = resolved.get(id) else { continue };
            let courtyard = Courtyard::capture(target);
            if let Some(reason) = outline_conflict_with(&outline, target, courtyard.as_ref(), true) {
                return Some((index, reason));
            }
        }
        None
    }

    fn outline_conflict(self, target: &FootprintView<'_>, courtyard: Option<&Courtyard>, check_origin_fallback: bool) -> Option<String> {
        let outline = self.outline_edges();
        outline_conflict_with(&outline, target, courtyard, check_origin_fallback)
    }
}

fn outline_conflict_with(
    outline: &Outline,
    target: &FootprintView<'_>,
    courtyard: Option<&Courtyard>,
    check_origin_fallback: bool,
) -> Option<String> {
    if let Some((_, _, error)) = &outline.cutout_error {
        // As for copper, an unresolved outline leaves no spot that is known to be on the board.
        return Some(format!("board outline cannot be checked: {}", error.trim_end_matches('.')));
    }
    if outline.polygons.is_empty() {
        return None;
    }
    let contours: Vec<Contour> = match courtyard {
        Some(courtyard) => courtyard.contours(),
        None => copper_bounds(target)
            .map(|[x, y, x2, y2]| Contour::quadrilateral([(x, y), (x2, y), (x2, y2), (x, y2)].map(|(x_nm, y_nm)| Point { x_nm, y_nm })))
            .into_iter()
            .collect(),
    };
    if contours.is_empty() {
        if check_origin_fallback && !outline.on_board(target.position) {
            return Some("leaves the board outline".to_owned());
        }
        return None;
    }
    if contours.iter().any(|contour| !outline.contains(contour) || edge_gap(&outline.edges, contour).1) {
        return Some(if courtyard.is_some() { "courtyard leaves the board" } else { "pad copper leaves the board" }.to_owned());
    }
    None
}

/// Bounds `[min_x, min_y, max_x, max_y]` of the placement's effective pad copper, or `None`
/// for a footprint without pads. Each pad counts every distinct land it has on any copper
/// layer, as DRC measures it: per-layer overrides replace the shared land, and resolved
/// pad-owned artwork widens its land. A pad without any land (a legacy center-only marker)
/// counts its center.
pub(crate) fn copper_bounds(footprint: &FootprintView<'_>) -> Option<[i64; 4]> {
    let boxes = footprint.pads.iter().flat_map(|pad| {
        let lands: Vec<[i64; 4]> = pad
            .copper_lands()
            .map(|land| {
                let [left, top, right, bottom] = land.contour().bounds();
                [left.floor() as i64, top.floor() as i64, right.ceil() as i64, bottom.ceil() as i64]
            })
            .collect();
        if lands.is_empty() { vec![[pad.center.x_nm, pad.center.y_nm, pad.center.x_nm, pad.center.y_nm]] } else { lands }
    });
    boxes.reduce(|[a, b, c, d], [x, y, x2, y2]| [a.min(x), b.min(y), c.max(x2), d.max(y2)])
}
