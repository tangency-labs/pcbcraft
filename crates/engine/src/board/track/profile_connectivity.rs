//! Prototype for shared nominal stock connectivity; not yet an inspection/publication path.
use super::{BoardView, CopperShape, IslandBuilder, PadContour, compares_every_pair, find, join, profile_material};
use crate::board::fill::Fill;
use pcbcraft_geometry::planar::{Operation, Regions, TOLERANCE_NM};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

// Both exact comparisons and spatial-index visits are bounded. No partly connected result
// escapes if the overall candidate cap, preparation cap, or cancellation is reached.
const MAX_PAIR_VISITS: usize = 2_000_000;
const MAX_OVERLAYS: usize = 4096;
const PAIR_BATCH: usize = 2048;

/// A contact-only or numerically indistinguishable boundary may connect but cannot establish
/// a positive-area path. Preserve it for refusing a negative result when it could matter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contact {
    Separate,
    Possible,
    Definite,
}

/// Convert a non-arc contact operand to the exact checked material recipe already used for
/// clipping. Reuse an existing analytic profile instead of reconstructing its holes.
fn regions(contour: &PadContour) -> Result<std::borrow::Cow<'_, Regions>, String> {
    if let Some(regions) = contour.resolved_regions() {
        Ok(std::borrow::Cow::Borrowed(regions))
    } else {
        contour.planar_region(|p| [p.x_nm, p.y_nm], 0).map(std::borrow::Cow::Owned).map_err(|e| e.to_string())
    }
}

/// Classify two already prepared pieces on one layer. A positive gap outside the checked
/// envelope is separate. Simple negative distance is penetration; for zero/rounded gaps
/// use an analytic intersection rather than promoting tangency to a connection.
fn contact(a: &PadContour, b: &PadContour, overlays: &mut usize) -> Result<Contact, String> {
    let gap = match (a.resolved_regions(), b.resolved_regions()) {
        (Some(region), _) => b.gap_to_region(region).map_err(|e| e.to_string())?,
        (_, Some(region)) => a.gap_to_region(region).map_err(|e| e.to_string())?,
        _ => a.gap(b),
    };
    if !gap.is_finite() {
        return Err("Cannot resolve separation between clipped copper pieces".into());
    }
    if gap > TOLERANCE_NM {
        return Ok(Contact::Separate);
    }
    if gap < -TOLERANCE_NM {
        return Ok(Contact::Definite);
    }
    // Native arcs that were proved inside stock retain the original cap. Its positive
    // penetration can count, but a near or equal gap is not an exact area certificate.
    if gap > 0.0 || a.arc_geometry().is_some() || b.arc_geometry().is_some() {
        return Ok(Contact::Possible);
    }
    *overlays = overlays.checked_sub(1).ok_or("Profile connectivity exceeded its contact overlay budget")?;
    let left = regions(a)?;
    let right = regions(b)?;
    let overlap = left.boolean(&right, Operation::Intersection).map_err(|e| e.to_string())?;
    let area = overlap.area().map_err(|e| e.to_string())?;
    Ok(if area.value_nm2 > area.error_bound_nm2 { Contact::Definite } else { Contact::Possible })
}

/// Resolve pad-to-via continuity from physical pieces and pre-proved plated edges, not
/// authored island IDs. Require this immutable source's current Ready slot at both ends (no
/// refill). A future host must still check that the source is its active session at publication.
/// `None` for a via means only a boundary-sensitive path could connect it.
pub(super) fn profile_pad_connections(
    view: BoardView<'_>,
    fill: Option<&Fill>,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<BTreeMap<Uuid, Option<bool>>, String> {
    let ready_generation = || {
        view.completed_zone_fill()
            .filter(|(_, ready)| fill.is_some_and(|requested| std::ptr::eq(requested, ready.as_ref())))
            .map(|(generation, _)| generation)
    };
    let generation = if view.zones().is_empty() {
        None
    } else {
        Some(ready_generation().ok_or("Profile connectivity requires the exact current Ready zone fill")?)
    };
    let material = profile_material::prepare(view, fill, &mut check)?;
    let (layers, shapes): (Vec<_>, Vec<_>) =
        material.contours.into_iter().map(|(layer, shape)| (Some(vec![layer]), CopperShape::Linear(shape))).unzip();
    let bounds = shapes.iter().map(CopperShape::bounds).collect();
    let count = shapes.len();
    let mut builder = IslandBuilder::with_path(0, shapes, bounds, layers, compares_every_pair(count));
    let mut possible: Vec<_> = (0..count).collect();
    for (a, b) in material.plated {
        check()?;
        join(&mut builder.parent, a, b);
        join(&mut possible, a, b);
    }
    let mut overlays = MAX_OVERLAYS;
    let mut visits = MAX_PAIR_VISITS;
    loop {
        check()?;
        let batch = visits.min(PAIR_BATCH);
        if batch == 0 {
            return Err("Profile connectivity exceeded its candidate visit budget".into());
        }
        let done = builder.advance_with(count, batch, TOLERANCE_NM, |builder, i, j| {
            if builder.layers[i] != builder.layers[j] {
                return Ok(false);
            }
            let [left, top, right, bottom] = builder.bounds[i];
            let [x0, y0, x1, y1] = builder.bounds[j];
            if left > x1 + TOLERANCE_NM || x0 > right + TOLERANCE_NM || top > y1 + TOLERANCE_NM || y0 > bottom + TOLERANCE_NM {
                return Ok(false);
            }
            check()?;
            let (CopperShape::Linear(a), CopperShape::Linear(b)) = (&builder.shapes[i], &builder.shapes[j]) else {
                return Err("Profile connectivity must use prepared contours".to_owned());
            };
            let kind = contact(a, b, &mut overlays)?;
            if kind != Contact::Separate {
                join(&mut possible, i, j);
            }
            Ok(kind == Contact::Definite)
        })?;
        if done {
            break;
        }
        visits -= batch;
    }
    check()?;
    let definite_pad_roots: BTreeSet<_> = material.pad_nodes.iter().map(|&node| find(&mut builder.parent, node)).collect();
    let possible_pad_roots: BTreeSet<_> = material.pad_nodes.iter().map(|&node| find(&mut possible, node)).collect();
    let mut results = BTreeMap::new();
    for (via, nodes) in material.via_nodes {
        check()?;
        let answer = if nodes.iter().any(|&node| definite_pad_roots.contains(&find(&mut builder.parent, node))) {
            Some(true)
        } else if nodes.iter().any(|&node| possible_pad_roots.contains(&find(&mut possible, node))) {
            None
        } else {
            Some(false)
        };
        results.insert(via, answer);
    }
    check()?;
    if generation.is_some() && ready_generation() != generation {
        return Err("Profile connectivity's Ready zone fill changed during calculation".into());
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::Point;

    /// A checked annulus rejects a conductor wholly inside its bore. A point tangent is
    /// possible, but penetration establishes a definite edge without changing authored rules.
    #[test]
    fn modeled_contact_distinguishes_bore_tangency_and_overlap() {
        // Mean radius 325 µm ± 175 µm gives a 150 µm bore and 500 µm rim.
        let annulus = Regions::circular_ring([0, 0], 325_000.0, 175_000.0).unwrap();
        let annulus = PadContour::from_regions(std::sync::Arc::new(annulus), Point { x_nm: 0, y_nm: 0 });
        let disk = |x_nm| {
            let point = Point { x_nm, y_nm: 0 };
            PadContour::capsule(point, point, 50_000.)
        };
        let mut budget = 4;
        assert_eq!(contact(&annulus, &disk(0), &mut budget).unwrap(), Contact::Separate);
        assert_eq!(contact(&annulus, &disk(550_000), &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&annulus, &disk(525_000), &mut budget).unwrap(), Contact::Definite);
    }

    /// A cutout vertex where two faces meet at one point must not certify a conductive neck.
    #[test]
    fn corner_contact_is_not_a_definite_stock_edge() {
        let contour = |points| PadContour::from_regions(std::sync::Arc::new(Regions::polygon(points).unwrap()), Point { x_nm: 0, y_nm: 0 });
        let left = contour(&[[-1_000_000, -1_000_000], [0, -1_000_000], [0, 0], [-1_000_000, 0]]);
        let corner = contour(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]);
        let overlap = contour(&[[-10_000, -10_000], [1_000_000, -10_000], [1_000_000, 1_000_000], [-10_000, 1_000_000]]);
        let mut budget = 2;
        assert_eq!(contact(&left, &corner, &mut budget).unwrap(), Contact::Possible);
        assert_eq!(contact(&left, &overlap, &mut budget).unwrap(), Contact::Definite);
        assert_eq!(budget, 0);
        assert!(contact(&left, &corner, &mut budget).unwrap_err().contains("overlay budget"));
    }
}
