//! The copper of one board layer as joined material, for outputs that need its exact outline or
//! area. It only reads the snapshot and never pours copper.
use super::{
    clearance::{BoardGeometry, index::Tree},
    fill::{CapturedZoneFill, ProblemKind, region},
    geometry::Contour,
    view::BoardView,
};
use pcbcraft_geometry::planar::Regions;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Pads, tracks, vias, etched footprint copper and the current zone fill of one layer, not yet
/// joined. `purpose` completes the advice to pour copper first, such as "exporting a copper layer".
///
/// # Errors
///
/// When the copper of the layer is not completely known: pours that are missing, stale or failed, a
/// teardrop on the layer, or geometry that cannot be derived.
pub(super) fn layer_copper(view: BoardView<'_>, layer: Uuid, purpose: &str) -> Result<Vec<Regions>, String> {
    // A teardrop is copper of its track's layer. Tracks are kept sorted by ID; a missing track
    // counts as on the layer, so it is refused.
    let tracks = view.tracks();
    let on_layer = |id: Uuid| tracks.binary_search_by_key(&id, |track| track.id).map_or(true, |index| tracks[index].layer == layer);
    if view.teardrops().iter().any(|teardrop| on_layer(teardrop.track)) {
        view.require_no_teardrops()?;
    }
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(view)?;
    let mut parts = geometry
        .items
        .iter()
        .filter(|item| !item.mechanical && item.layers.contains(&layer))
        .map(|item| material(&item.contour))
        .collect::<Result<Vec<_>, _>>()?;
    for (_, path) in view.etched_footprint_copper()?.iter().filter(|(_, path)| path.layer == layer) {
        parts.push(region(&Contour::polygon(path.points.clone().into(), 0), 0)?);
    }
    if view.zones().iter().any(|zone| zone.layers.contains(&layer)) {
        let fill = match view.capture_zone_fill() {
            CapturedZoneFill::Disabled => return Err(format!("Copper pours are removed. Use Pour copper before {purpose}.")),
            CapturedZoneFill::Enabled(Some(Ok(fill))) if fill.board == view.target => fill,
            CapturedZoneFill::Enabled(Some(Err(message))) => return Err(format!("Copper zones could not be poured: {message}")),
            CapturedZoneFill::Enabled(_) => {
                return Err(format!("Copper zones are not poured for the current board yet. Use Pour copper and let it finish before {purpose}."));
            }
        };
        let unfilled = fill.problems.iter().find(|problem| {
            matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable)
                && view.zones().iter().any(|zone| zone.id == problem.zone && zone.layers.contains(&layer))
        });
        if let Some(problem) = unfilled {
            return Err(format!("A copper zone has no fill: {}", problem.message));
        }
        parts.extend(fill.zones.iter().filter(|zone| zone.layer == layer).flat_map(|zone| &zone.islands).map(|island| island.region.clone()));
    }
    Ok(parts)
}

/// Join overlapping shapes, so that the pieces of the result do not overlap. Shapes whose boxes do
/// not meet are joined apart from each other, so the work follows how tangled the copper is, not
/// the size of the board.
pub(super) fn joined(parts: Vec<Regions>) -> Result<Vec<Regions>, String> {
    let mut parts: Vec<_> = parts.into_iter().filter_map(|part| part.bounds_nm().map(|bounds| (part, bounds))).collect();
    let bounds: Vec<_> = parts.iter().map(|(_, bounds)| *bounds).collect();
    let mut pieces = Vec::new();
    for group in touching_groups(&bounds) {
        if let [only] = group.as_slice() {
            pieces.push(std::mem::take(&mut parts[*only].0));
        } else {
            let inputs: Vec<_> = group.into_iter().map(|index| parts[index].0.clone()).collect();
            pieces.push(Regions::union_all(&inputs).map_err(|error| error.to_string())?);
        }
    }
    Ok(pieces)
}

/// Group shapes by their boxes, given in board nanometres: two shapes share a group when their
/// boxes meet, edges and corners included, directly or through a chain of other boxes that meet.
/// Shapes in different groups cannot share any point, so each group can be joined on its own.
/// Groups come in the order of their first shape, each listing its shapes in ascending order.
pub(in crate::board) fn touching_groups(bounds: &[[f64; 4]]) -> Vec<Vec<usize>> {
    touching_groups_within(bounds, &mut |_| true).unwrap_or_default()
}

/// [`touching_groups`] that reports its work to `charge` before doing more: one unit for each
/// box search plus one for each candidate the search returns, including shapes already grouped.
/// When `charge` answers `false` the grouping stops and returns `None`, so a caller with a work
/// budget is not held by many mutually overlapping boxes.
pub(in crate::board) fn touching_groups_within(bounds: &[[f64; 4]], charge: &mut dyn FnMut(usize) -> bool) -> Option<Vec<Vec<usize>>> {
    let tree = Tree::new(bounds.to_vec());
    let mut seen = vec![false; bounds.len()];
    let mut groups = Vec::new();
    for first in 0..bounds.len() {
        if std::mem::replace(&mut seen[first], true) {
            continue;
        }
        let mut group = vec![first];
        let mut next = 0;
        // Shapes drawn on top of each other have one box; search it once.
        let mut searched = BTreeSet::new();
        while let Some(&index) = group.get(next) {
            next += 1;
            if !searched.insert(bounds[index].map(f64::to_bits)) {
                continue;
            }
            if !charge(1) {
                return None;
            }
            let candidates = tree.candidates(bounds[index], 0.);
            if !charge(candidates.len()) {
                return None;
            }
            for other in candidates {
                if !std::mem::replace(&mut seen[other], true) {
                    group.push(other);
                }
            }
        }
        group.sort_unstable();
        groups.push(group);
    }
    Some(groups)
}

/// The exact material of one contour, circular sweeps included.
pub(super) fn material(contour: &Contour) -> Result<Regions, String> {
    match contour.arc_geometry() {
        Some(arc) => arc.stroke_regions(0.).map_err(|error| error.to_string()),
        None => region(contour, 0),
    }
}
