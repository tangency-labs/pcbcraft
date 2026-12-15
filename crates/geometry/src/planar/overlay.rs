//! Spatially balanced operations on already grouped material and holes.
use super::{Operation, Region2, Regions, Result, bounds, checked, kernel};

/// Combine nearby operands first. Retain input hole ownership when a single region
/// already represents the entire subtree.
pub(super) fn union(regions: &[Region2]) -> Result<Regions> {
    let mut parts: Vec<_> = regions.iter().map(|r| (bounds::loop_bounds(&r.outer), r)).collect();
    unite_parts(&mut parts)
}

/// Recursively unite nearby inputs while retaining the holes of untouched regions.
fn unite_parts(parts: &mut [(bounds::Bounds, &Region2)]) -> Result<Regions> {
    match parts {
        [] => return Ok(Regions::default()),
        [(_, region)] => return checked(vec![(**region).clone()]),
        _ => {}
    }
    let bbox = parts.iter().fold(bounds::empty(), |b, (p, _)| bounds::join(b, *p));
    let axis = usize::from(bbox[3] - bbox[1] > bbox[2] - bbox[0]);
    let mid = parts.len() / 2;
    parts.select_nth_unstable_by(mid, |(a, _), (b, _)| (a[axis] + a[axis + 2]).total_cmp(&(b[axis] + b[axis + 2])));
    let (left, right) = parts.split_at_mut(mid);
    boolean(&unite_parts(left)?, &unite_parts(right)?, Operation::Union)
}

/// Carry distant regions through and send declined analytic operations to SolidCore.
pub(super) fn boolean(a: &Regions, b: &Regions, op: Operation) -> Result<Regions> {
    with_fallback(a, b, op, kernel::boolean)
}

/// Use the same analytic fast path but never copy a retained native-only B-rep.
pub(super) fn profile_boolean(a: &Regions, b: &Regions, op: Operation) -> Result<Regions> {
    with_fallback(a, b, op, kernel::profile_boolean)
}

/// Share locality filtering and the exact fast path across both operand bases.
fn with_fallback(a: &Regions, b: &Regions, op: Operation, fallback: fn(&Regions, &Regions, Operation) -> Result<Regions>) -> Result<Regions> {
    if a.is_empty() || b.is_empty() {
        return Ok(match op {
            Operation::Union if a.is_empty() => b.clone(),
            Operation::Difference | Operation::Union => a.clone(),
            Operation::Intersection => Regions::default(),
        });
    }
    // Retain complete distant regions verbatim. Only islands whose outer envelopes
    // can meet the other operand need to participate in the planar operation.
    let bounds_a = a.profile_bounds();
    let bounds_b = b.profile_bounds();
    let mut carry = Vec::new();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for (region, envelope) in a.regions.iter().zip(bounds_a) {
        if bounds_b.iter().any(|other| bounds::near(envelope[0], other[0], super::BOX_RESERVE_MM)) {
            left.push(region);
        } else if op != Operation::Intersection {
            carry.push(region.clone());
        }
    }
    for (region, envelope) in b.regions.iter().zip(bounds_b) {
        if bounds_a.iter().any(|other| bounds::near(envelope[0], other[0], super::BOX_RESERVE_MM)) {
            right.push(region);
        } else if op == Operation::Union {
            carry.push(region.clone());
        }
    }
    if left.is_empty() {
        return distinct(carry);
    }
    let subset = |input: &Regions, parts: Vec<&Region2>| Regions {
        regions: parts.into_iter().cloned().collect(),
        assembled: input.assembled,
        ..Default::default()
    };
    let aa;
    let bb;
    let a = if left.len() == a.region_count() {
        a
    } else {
        aa = subset(a, left);
        &aa
    };
    let b = if right.len() == b.region_count() {
        b
    } else {
        bb = subset(b, right);
        &bb
    };
    let result = match super::arrangement::boolean(a, b, op) {
        Some(result) => assembled(result)?,
        None => fallback(a, b, op)?,
    };
    if carry.is_empty() {
        return Ok(result);
    }
    carry.extend(result.regions);
    distinct(carry)
}

/// The loops already belong to their respective faces and the reunited components
/// are spatially independent. A later solid operation can build these faces directly.
fn distinct(regions: Vec<Region2>) -> Result<Regions> {
    let mut regions = super::checked_assembled(regions)?;
    regions.assembled = true;
    Ok(regions)
}

/// Remove artificial split points on one supporting circle or straight line before
/// passing a planar result to the offsetter or mesher. A 2 nm portion of a much
/// longer arc can otherwise become a standalone B-rep edge.
pub(super) fn assembled(result: Regions) -> Result<Regions> {
    let mut regions = result.regions;
    for region in &mut regions {
        for path in std::iter::once(&mut region.outer).chain(&mut region.holes) {
            let mut merged = Vec::with_capacity(path.segs.len());
            for edge in path.segs.drain(..) {
                if let Some(last) = merged.last_mut()
                    && let Some(one) = merge_edges(*last, edge)
                {
                    *last = one;
                } else {
                    merged.push(edge);
                }
            }
            if merged.len() > 1
                && let Some(one) = merge_edges(merged[merged.len() - 1], merged[0])
            {
                merged[0] = one;
                merged.pop();
            }
            path.segs = merged;
        }
    }
    distinct(regions)
}

/// Merge consecutive pieces only when their support, direction and endpoints agree
/// within tolerance and the combined edge can be built by SolidCore.
fn merge_edges(first: solidcore_record::Seg2, second: solidcore_record::Seg2) -> Option<solidcore_record::Seg2> {
    use solidcore_record::Seg2;
    const JOIN: f64 = super::TOLERANCE_MM * 0.0001;
    let dist = |a: super::Vec2, b: super::Vec2| (a.x - b.x).hypot(a.y - b.y);
    match (first, second) {
        (Seg2::Line { a, b }, Seg2::Line { a: c, b: d }) if dist(b, c) <= JOIN => {
            let u = b - a;
            let v = d - b;
            let length = dist(a, d);
            (length > 0. && u.x * v.x + u.y * v.y > 0. && (u.x * v.y - u.y * v.x).abs() <= JOIN * length).then_some(Seg2::Line { a, b: d })
        }
        (Seg2::Arc { center, radius, start, sweep }, Seg2::Arc { center: c, radius: r, start: t, sweep: s }) => {
            let total = sweep + s;
            let at = |o: super::Vec2, r: f64, t: f64| o + super::Vec2::new(t.cos(), t.sin()) * r;
            let full = std::f64::consts::TAU;
            let angle = total.clamp(-full, full);
            // SolidCore treats arcs inside its 0.01-degree window as circles,
            // which requires the endpoint mismatch to be within the model tolerance.
            let gap = full - angle.abs();
            let buildable = gap > (0.01_f64 + 1e-11).to_radians() || gap * radius <= super::TOLERANCE_MM;
            (buildable
                && sweep.signum() == s.signum()
                && (total.abs() - full) * radius <= JOIN
                && dist(center, c) + (radius - r).abs() <= JOIN
                && dist(at(center, radius, start + sweep), at(c, r, t)) <= JOIN
                && dist(at(center, radius, start + angle), at(c, r, t + s)) <= JOIN)
                .then_some(Seg2::Arc { center, radius, start, sweep: angle })
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "overlay_tests.rs"]
mod tests;
