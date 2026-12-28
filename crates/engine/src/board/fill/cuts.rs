//! Local Boolean operands for plane keepouts and thermal reliefs.
use super::*;
use crate::board::clearance::index::Tree;

/// Match the planar adapter's reserve for routing close or touching envelopes through
/// the same exact Boolean. The index never decides the shape of a cut.
pub(super) const BOUND_RESERVE_NM: f64 = 50.;

/// Inclusive envelope overlap, expanded by the required cut distance.
pub(super) fn near(a: [f64; 4], b: [f64; 4], grow_nm: f64) -> bool {
    a[0] <= b[2] + grow_nm && b[0] <= a[2] + grow_nm && a[1] <= b[3] + grow_nm && b[1] <= a[3] + grow_nm
}

/// Fold neighboring keepouts into an expanded plane when the geometry proves the
/// same union. A keepout that can extend beyond the plane remains an independent cut.
pub(super) fn add_plane(keepouts: &mut Vec<Keepout>, plane: Regions, canceled: Option<&AtomicBool>) -> Result<(), String> {
    let Some(envelope) = plane.bounds_nm() else { return Ok(()) };
    let candidates: Vec<_> = keepouts
        .iter()
        .enumerate()
        .filter_map(|(index, cut)| cut.region.bounds_nm().filter(|bounds| near(*bounds, envelope, BOUND_RESERVE_NM)).map(|bounds| (index, bounds)))
        .collect();
    let tree = Tree::new(candidates.iter().map(|(_, bounds)| *bounds).collect());
    let plane = plane
        .fill_covered_holes(|hole| {
            if check_cancel(canceled).is_err() {
                return Vec::new();
            }
            tree.candidates(hole, BOUND_RESERVE_NM).into_iter().map(|index| &keepouts[candidates[index].0].region).collect()
        })
        .map_err(|error| error.to_string())?
        .unwrap_or(plane);
    check_cancel(canceled)?;
    let mut redundant = vec![false; keepouts.len()];
    for (index, bounds) in candidates {
        check_cancel(canceled)?;
        redundant[index] = plane.covers_box(bounds).map_err(|error| error.to_string())?;
    }
    let mut index = 0;
    keepouts.retain(|_| {
        let keep = !redundant[index];
        index += 1;
        keep
    });
    keepouts.push(Keepout::plane(plane));
    Ok(())
}

pub(super) struct Cuts {
    pub(super) shapes: Vec<Regions>,
    bounds: Vec<[f64; 4]>,
    tree: Tree,
}

impl Cuts {
    /// Preserve stable source order so grouping and Boolean input do not depend on index order.
    pub(super) fn new(shapes: Vec<Regions>) -> Self {
        let (shapes, bounds): (Vec<_>, Vec<_>) = shapes.into_iter().filter_map(|shape| shape.bounds_nm().map(|bounds| (shape, bounds))).unzip();
        let tree = Tree::new(bounds.clone());
        Self { shapes, bounds, tree }
    }

    pub(super) fn candidates(&self, bounds: [f64; 4]) -> Vec<usize> {
        self.tree.candidates(bounds, BOUND_RESERVE_NM)
    }

    /// Subtract every clearance cut from the zone's stock. If the kernel refuses to relate
    /// boundaries that touch or nearly touch (#1177), retry with every cut grown by each
    /// [`TANGENT_RETRY_GROWTH_NM`] step in turn. Growth only removes more copper, so a retried
    /// fill keeps at least the requested clearance and lies at most the last step further
    /// from it. Cancellation and other errors are returned unchanged, without a retry.
    pub(super) fn subtract_zone_clearances(&self, stock: Regions, canceled: Option<&AtomicBool>) -> Result<Regions, String> {
        let exact = match self.subtract_exact_clearances(stock.clone(), canceled) {
            Ok(material) => return Ok(material),
            Err(error) if near_coincidence_refusal(&error) => error,
            Err(error) => return Err(error),
        };
        let mut failures = Vec::new();
        for growth in TANGENT_RETRY_GROWTH_NM {
            check_cancel(canceled)?;
            let grown = self.grown(growth, canceled).map_err(|error| format!("{exact}; growing clearance cuts by {growth} nm: {error}"))?;
            match grown.subtract_exact_clearances(stock.clone(), canceled) {
                Ok(material) => return Ok(material),
                Err(error) if near_coincidence_refusal(&error) => failures.push(format!("cuts grown by {growth} nm: {error}")),
                Err(error) => return Err(format!("{exact}; cuts grown by {growth} nm: {error}")),
            }
        }
        Err(format!("{exact}; {}", failures.join("; ")))
    }

    /// The same cuts, each expanded outward by `growth_nm` with rounded corners. Holes in a
    /// cut shrink by the same distance. An offset the kernel refuses is an error.
    fn grown(&self, growth_nm: i64, canceled: Option<&AtomicBool>) -> Result<Self, String> {
        let mut shapes = Vec::with_capacity(self.shapes.len());
        for shape in &self.shapes {
            check_cancel(canceled)?;
            shapes.push(shape.offset_line_arc(growth_nm).map_err(|error| error.to_string())?);
        }
        Ok(Self::new(shapes))
    }

    /// Prefer a local retry for a group whose union the kernel cannot classify.
    /// If the local retry also fails, preserve the reverse-order whole-zone recovery.
    fn subtract_exact_clearances(&self, stock: Regions, canceled: Option<&AtomicBool>) -> Result<Regions, String> {
        let Some(bounds) = stock.bounds_nm() else { return Ok(stock) };
        if let Some(material) = stock.difference_many(&self.shapes) {
            return Ok(material);
        }
        let combined_error = match self.subtract_grouped(stock.clone(), canceled, true) {
            Ok(material) => return Ok(material),
            Err(error) if order_dependent_refusal(&error) => error,
            Err(error) => return Err(error),
        };
        self.subtract_individually(stock, self.candidates(bounds), canceled)
            .map_err(|error| format!("{combined_error}; individual clearance cut: {error}"))
    }

    /// Subtract the exact cutters in reverse source order. Different intermediate
    /// boundaries can avoid a kernel refusal without changing the requested difference.
    fn subtract_individually(&self, mut stock: Regions, indices: Vec<usize>, canceled: Option<&AtomicBool>) -> Result<Regions, String> {
        for index in indices.into_iter().rev() {
            check_cancel(canceled)?;
            stock = clip(&stock, &self.shapes[index], Operation::Difference)?;
            if stock.is_empty() {
                break;
            }
        }
        Ok(stock)
    }

    /// Subtraction only needs cutters that can reach this operand's envelope.
    pub(super) fn subtract(&self, stock: Regions, canceled: Option<&AtomicBool>) -> Result<Regions, String> {
        self.subtract_grouped(stock, canceled, false)
    }

    /// Group nearby cutters. A zone may cut an uncombinable component separately
    /// before applying the other components, whose source envelopes are disjoint.
    fn subtract_grouped(&self, mut stock: Regions, canceled: Option<&AtomicBool>, retry_components: bool) -> Result<Regions, String> {
        let Some(bounds) = stock.bounds_nm() else { return Ok(stock) };
        let candidates = self.candidates(bounds);
        if candidates.is_empty() {
            return Ok(stock);
        }
        // Small operations already benefit from the kernel's balanced union and need
        // no second spatial pass.
        if candidates.len() < 12 {
            let shapes: Vec<_> = candidates.into_iter().map(|i| self.shapes[i].clone()).collect();
            return difference(&stock, &shapes);
        }

        // Only neighboring cutters need a Boolean union. A group may split into several
        // analytic components, all of which are retained in the resulting local operand.
        let mut groups = Vec::new();
        let mut enclosed = Vec::new();
        let mut boundary = Vec::new();
        for group in components(&self.tree, &self.bounds, &candidates, canceled)? {
            check_cancel(canceled)?;
            let mut inside = true;
            for &index in &group {
                check_cancel(canceled)?;
                if !stock.covers_box(self.bounds[index]).map_err(|e| e.to_string())? {
                    inside = false;
                    break;
                }
            }
            let shapes: Vec<_> = group.iter().map(|&i| self.shapes[i].clone()).collect();
            match union(&shapes) {
                Ok(combined) => {
                    let ids = if inside { &mut enclosed } else { &mut boundary };
                    ids.push(groups.len());
                    groups.push(combined);
                }
                Err(error) if retry_components && order_dependent_refusal(&error) => {
                    stock =
                        self.subtract_individually(stock, group, canceled).map_err(|cause| format!("{error}; individual component cut: {cause}"))?;
                    if stock.is_empty() {
                        return Ok(stock);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        check_cancel(canceled)?;
        if !enclosed.is_empty() {
            // Removing a boundary group cannot touch any enclosed source envelope.
            // Preserve that separation even if the resulting aggregate bounds overlap.
            let result = if boundary.is_empty() {
                stock.subtract_independent_enclosed(&groups)
            } else {
                let outside: Vec<_> = boundary.into_iter().map(|id| groups[id].clone()).collect();
                let clipped = difference(&stock, &outside);
                check_cancel(canceled)?;
                match clipped {
                    Ok(clipped) => {
                        let inside: Vec<_> = enclosed.into_iter().map(|id| groups[id].clone()).collect();
                        clipped.subtract_independent_enclosed(&inside)
                    }
                    Err(_) => Ok(None),
                }
            };
            check_cancel(canceled)?;
            if let Some(result) = result.map_err(|e| e.to_string())? {
                return Ok(result);
            }
        }
        subtract_groups(stock, groups, canceled)
    }
}

/// Restrict the alternate Boolean ordering to the kernel refusals it addresses: a point
/// the kernel cannot classify, or a result loop left open where a cutter's vertex meets
/// another boundary (#856). Subtracting the cutters one at a time builds different
/// intermediate boundaries; other errors are returned unchanged.
fn order_dependent_refusal(error: &str) -> bool {
    error.contains("compute_point_parameters: no single nearest point") || error.contains("boundary loop that does not close")
}

/// Grow the clearance cuts by these distances, in order, when the kernel cannot relate
/// boundaries that touch or nearly touch (#1177). Two cuts whose offsets are exactly
/// tangent, or overlap by a few nanometres near coordinates of about 100 mm, can share
/// vertices the kernel's topology intersector relates twice. Growing every cut moves such
/// a contact tens of nanometres into a clear crossing. The second step covers a contact
/// that the first growth itself makes tangent. Both stay within the 100 nm limit to which
/// fabrication output writes the fill.
pub(super) const TANGENT_RETRY_GROWTH_NM: [i64; 2] = [20, 100];

/// Kernel refusals that a slightly different boundary arrangement can avoid: the
/// topology intersector relating one entity to two others where boundaries touch or
/// nearly touch (#1177), and the order-dependent refusals above. Budget, cancellation and
/// other errors are not retried.
fn near_coincidence_refusal(error: &str) -> bool {
    error.contains("relating the operands' entities failed") || error.contains("already related") || order_dependent_refusal(error)
}

/// Envelopes in separate components cannot influence each other's Boolean operands.
/// Keep source order within each component for stable kernel input.
pub(super) fn components(tree: &Tree, bounds: &[[f64; 4]], candidates: &[usize], canceled: Option<&AtomicBool>) -> Result<Vec<Vec<usize>>, String> {
    let mut visited = vec![true; bounds.len()];
    candidates.iter().for_each(|&i| visited[i] = false);
    let mut groups = Vec::new();
    for id in candidates.iter().copied() {
        if std::mem::replace(&mut visited[id], true) {
            continue;
        }
        let mut group = vec![id];
        let mut next = 0;
        while next < group.len() {
            check_cancel(canceled)?;
            for neighbor in tree.candidates(bounds[group[next]], BOUND_RESERVE_NM) {
                if !std::mem::replace(&mut visited[neighbor], true) {
                    group.push(neighbor);
                }
            }
            next += 1;
        }
        group.sort_unstable();
        groups.push(group);
    }
    Ok(groups)
}

/// Apply complex cuts first, so a boundary crossing or one intertwined thermal and
/// track does not send all independent footprints through the same large Boolean.
/// Prove enclosure again against the resulting stock before assembling its holes.
fn subtract_groups(mut stock: Regions, groups: Vec<Regions>, canceled: Option<&AtomicBool>) -> Result<Regions, String> {
    // The covers-box proof applies to mutually separated cutter envelopes. Envelopes
    // may meet even when the individual inputs of two prior unions were disjoint.
    let cuts = Cuts::new(groups);
    let candidates: Vec<_> = (0..cuts.shapes.len()).collect();
    let mut enclosed = Vec::new();
    for group in components(&cuts.tree, &cuts.bounds, &candidates, canceled)? {
        check_cancel(canceled)?;
        let shapes: Vec<_> = group.into_iter().map(|i| cuts.shapes[i].clone()).collect();
        let shape = union(&shapes)?;
        if let Some(bounds) = shape.bounds_nm() {
            enclosed.push((shape, bounds));
        }
    }
    loop {
        let mut remaining = Vec::new();
        let mut exact = Vec::new();
        for (group, bounds) in enclosed {
            check_cancel(canceled)?;
            if stock.covers_box(bounds).map_err(|e| e.to_string())? {
                remaining.push((group, bounds));
            } else {
                exact.push(group);
            }
        }
        if exact.is_empty() {
            enclosed = remaining;
            break;
        }
        stock = difference(&stock, &exact)?;
        if remaining.is_empty() || stock.is_empty() {
            return Ok(stock);
        }
        enclosed = remaining;
    }
    let interior: Vec<_> = enclosed.into_iter().map(|(group, _)| group).collect();
    check_cancel(canceled)?;
    if let Some(result) = stock.subtract_enclosed(&interior).map_err(|e| format!("Could not assemble zone clearance holes: {e}"))? {
        return Ok(result);
    }
    difference(&stock, &interior).map_err(|e| format!("Could not subtract overlapping or boundary clearance cuts: {e}"))
}

/// Keep the original exact Boolean path for small, overlapping, boundary or uncertain cuts.
fn difference(stock: &Regions, cutters: &[Regions]) -> Result<Regions, String> {
    if cutters.len() > 1
        && let Some(result) = stock.difference_many(cutters)
    {
        return Ok(result);
    }
    clip(stock, &union(cutters)?, Operation::Difference)
}

fn union(regions: &[Regions]) -> Result<Regions, String> {
    match regions {
        [only] => Ok(only.clone()),
        _ => Regions::union_all(regions).map_err(|e| e.to_string()),
    }
}

/// A spoke reaches the plane if material survives the gaps, stock and foreign cuts.
/// Subtract accepted raw spokes from the gaps: final zone assembly still clips their
/// contribution to stock and excludes foreign material. If reordering these Booleans
/// fails, retry in the original order with clipped spokes.
///
/// A spoke that reaches another pad's gap is first cut back by [`own_spoke`], so a gap is
/// only ever opened where the crossing pad's own gap covers the same place (#1966).
///
/// `gaps` and `bodies` hold one region per pad, in the same order, and each candidate names
/// the index of its pad in them. The second result counts, per pad, the spokes that reach the
/// fill from that pad (see `reaches`). A missing gap, or an index outside `bodies`, is an
/// error, never a silently uncounted spoke.
pub(super) fn thermal_gaps(
    stock: Option<&Regions>,
    foreign: &Cuts,
    gaps: Vec<Regions>,
    bodies: &[Regions],
    candidates: impl IntoIterator<Item = (usize, Result<Regions, String>)>,
    canceled: Option<&AtomicBool>,
) -> Result<(Vec<Regions>, Vec<usize>), String> {
    let gaps = Cuts::new(gaps);
    if gaps.shapes.len() != bodies.len() {
        return Err("A thermal pad has no relief gap.".into());
    }
    let mut spokes = Vec::new();
    for (pad, candidate) in candidates {
        check_cancel(canceled)?;
        let spoke = candidate?;
        let body = bodies.get(pad).ok_or("A thermal spoke has no pad.")?;
        if let Some(spoke) = own_spoke(spoke, pad, body, &gaps, canceled)? {
            spokes.push((pad, spoke));
        }
    }

    let clip_spoke = |spoke: Regions| {
        let clipped = match (stock, spoke.bounds_nm()) {
            (Some(stock), Some(bounds)) if !stock.covers_box(bounds).map_err(|e| e.to_string())? => clip(&spoke, stock, Operation::Intersection)?,
            _ => spoke,
        };
        foreign.subtract(clipped, canceled)
    };
    let calculate = |clip_first: bool| -> Result<(Vec<Regions>, Vec<usize>), String> {
        let mut connected = Vec::new();
        let mut reached = vec![0; bodies.len()];
        for (pad, spoke) in &spokes {
            check_cancel(canceled)?;
            let pad = *pad;
            let body = &bodies[pad];
            if clip_first {
                let clipped = clip_spoke(spoke.clone())?;
                if !gaps.subtract(clipped.clone(), canceled)?.is_empty() {
                    if reaches(&clipped, body, &gaps, canceled)? {
                        reached[pad] += 1;
                    }
                    connected.push(clipped);
                }
            } else {
                let outside_gaps = gaps.subtract(spoke.clone(), canceled)?;
                if !outside_gaps.is_empty() && !clip_spoke(outside_gaps)?.is_empty() {
                    let within_stock = match (stock, spoke.bounds_nm()) {
                        (Some(stock), Some(bounds)) => stock.covers_box(bounds).map_err(|e| e.to_string())?,
                        _ => true,
                    };
                    let clear_of_foreign = spoke.bounds_nm().is_none_or(|bounds| foreign.candidates(bounds).is_empty());
                    let counts = if within_stock && clear_of_foreign {
                        reaches(spoke, body, &gaps, canceled)?
                    } else {
                        reaches(&clip_spoke(spoke.clone())?, body, &gaps, canceled)?
                    };
                    if counts {
                        reached[pad] += 1;
                    }
                    connected.push(spoke.clone());
                }
            }
        }
        let connected = Cuts::new(connected);
        let mut shapes = Vec::with_capacity(gaps.shapes.len());
        for gap in &gaps.shapes {
            check_cancel(canceled)?;
            shapes.push(connected.subtract(gap.clone(), canceled)?);
        }
        Ok((shapes, reached))
    };
    match calculate(false) {
        Ok(result) => Ok(result),
        Err(first) => {
            check_cancel(canceled)?;
            calculate(true).map_err(|second| format!("{first}; original thermal clipping order: {second}"))
        }
    }
}

/// Cut one pad's raw spoke back so that it carries no copper into another pad's relief gap.
/// The spoke keeps its full width inside its own pad's gap, also where a neighbor's gap
/// overlaps it: otherwise the gaps of closely spaced pads would narrow or cut off every spoke
/// between them. Beyond its own gap it stops where it enters any other gap. Only the pieces
/// that touch the pad are kept; `None` means that there are none.
///
/// `pad` is the pad's index in `gaps`. A spoke near no other gap is returned unchanged. When
/// the kernel cannot relate the two gaps' boundaries, the pad's own gap is grown by each
/// [`TANGENT_RETRY_GROWTH_NM`] step in turn, so the spoke may then reach that far into the
/// other gap. Cancellation and other errors are returned.
fn own_spoke(spoke: Regions, pad: usize, body: &Regions, gaps: &Cuts, canceled: Option<&AtomicBool>) -> Result<Option<Regions>, String> {
    let Some(bounds) = spoke.bounds_nm() else { return Ok(None) };
    let others: Vec<_> = gaps.candidates(bounds).into_iter().filter(|&index| index != pad).collect();
    if others.is_empty() {
        return Ok(Some(spoke));
    }
    let trim = |own: &Regions| -> Result<Regions, String> {
        let mut closed = Vec::with_capacity(others.len());
        for &index in &others {
            check_cancel(canceled)?;
            closed.push(clip(&gaps.shapes[index], own, Operation::Difference)?);
        }
        difference(&spoke, &closed)
    };
    let own = &gaps.shapes[pad];
    let mut trimmed = trim(own);
    for growth in TANGENT_RETRY_GROWTH_NM {
        if !trimmed.as_ref().is_err_and(|error| near_coincidence_refusal(error)) {
            break;
        }
        check_cancel(canceled)?;
        trimmed = own.offset_line_arc(growth).map_err(|error| error.to_string()).and_then(|own| trim(&own));
    }
    let mut pieces = Vec::new();
    for piece in trimmed?.islands() {
        check_cancel(canceled)?;
        if !clip(&piece, body, Operation::Intersection)?.is_empty() {
            pieces.push(piece);
        }
    }
    if pieces.is_empty() { Ok(None) } else { union(&pieces).map(Some) }
}

/// A spoke connects its pad only through one connected piece that touches the pad and
/// also leaves every thermal gap. Foreign copper that severs the spoke inside the gap can
/// leave an accepted stub outside it, but that stub does not count for the pad.
pub(super) fn reaches(spoke: &Regions, body: &Regions, gaps: &Cuts, canceled: Option<&AtomicBool>) -> Result<bool, String> {
    for piece in spoke.islands() {
        check_cancel(canceled)?;
        if !clip(&piece, body, Operation::Intersection)?.is_empty() && !gaps.subtract(piece, canceled)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}
