//! Minimum distance in the common board frame. Bodies are already placed, e.g. by
//! [`crate::StepRead::placed_bodies`] followed by [`Body::transformed`]. No file IO or mutation.
//! Only construction-proven rectangular stock gets an analytic result. A mesh estimate is
//! **not** evidence of clearance, even when the measured gap exceeds the chord tolerance.

use crate::{Body, BoundingBox, ErrorCode, GeometryError, MAX_LENGTH_NM, Result, Transform, substrate};

mod mesh;

/// Stable occurrence IDs belong to the caller, not the (possibly repeated) STEP product name.
#[derive(Clone, Copy, Debug)]
pub enum Geometry<'a> {
    Placed(&'a Body),
    Missing,
    /// For example, an incomplete STEP read with refused solids.
    Unsupported,
}

/// A closest pair, rounded to board nanometres. Intersecting solids have zero distance
/// and a shared point. The distance is not a signed penetration depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub distance_nm: i64,
    pub on_subject_nm: [i64; 3],
    pub on_reference_nm: [i64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Separated,
    Touching,
    Penetrating,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distance {
    Analytic(Measurement, Relation),
    /// Rounded mesh geometry; contact and penetration are not certified.
    Approximate(Measurement),
    Missing,
    Unsupported,
}

/// Compare a board and its bound or unbound occurrences against the same reference, in
/// input order. Include unbound placements as `Missing`; do not omit incomplete geometry.
/// Each result retains both caller identities and its own error, even if a sibling failed.
pub fn against_reference<'a, Id: Copy>(
    subjects: impl IntoIterator<Item = (Id, Geometry<'a>)>,
    (reference_id, reference): (Id, Geometry<'a>),
) -> impl Iterator<Item = (Id, Id, Result<Distance>)> {
    subjects.into_iter().map(move |(id, subject)| (id, reference_id, minimum(subject, reference)))
}

/// Compare two placed bodies. Missing takes precedence over unsupported.
///
/// # Errors
/// Returns the kernel error for unavailable tessellation or an operation failure for
/// empty or degenerate meshes. Exceeding the 2,000,000 triangle-pair budget returns
/// [`ErrorCode::OperationFailed`] with [`GeometryError::is_size_limit`] set. No partial result.
pub fn minimum(subject: Geometry<'_>, reference: Geometry<'_>) -> Result<Distance> {
    use Geometry::*;
    match (subject, reference) {
        (Missing, _) | (_, Missing) => Ok(Distance::Missing),
        (Unsupported, _) | (_, Unsupported) => Ok(Distance::Unsupported),
        (Placed(a), Placed(b)) => match (a.block, b.block) {
            (Some(a), Some(b)) => Ok(blocks(a, b)),
            _ => {
                let a = substrate::tessellate(a, 10_000)?;
                let b = substrate::tessellate(b, 10_000)?;
                mesh::estimate(&a, &b).map(Distance::Approximate)
            }
        },
    }
}

// Only signed permutations and integer translations preserve the exact block representation.
pub(super) fn placed_block(b: &BoundingBox, t: &Transform) -> Option<BoundingBox> {
    let mut out = BoundingBox { min_nm: t.translation_nm, max_nm: t.translation_nm };
    for (i, axis) in t.axes.iter().enumerate() {
        let j = axis.iter().position(|v| v.abs() == 1.)?;
        if axis.iter().filter(|&&v| v != 0.).count() != 1 || out.min_nm[j] != out.max_nm[j] {
            return None;
        }
        let sign = axis[j] as i64;
        let (p, q) = (sign * b.min_nm[i], sign * b.max_nm[i]);
        out.min_nm[j] += p.min(q);
        out.max_nm[j] += p.max(q);
        if out.min_nm[j] < -MAX_LENGTH_NM || out.max_nm[j] > MAX_LENGTH_NM {
            return None;
        }
    }
    Some(out)
}

fn blocks(a: BoundingBox, b: BoundingBox) -> Distance {
    let mut m = Measurement { distance_nm: 0, on_subject_nm: [0; 3], on_reference_nm: [0; 3] };
    let mut squared = 0_i128;
    let mut touching = false;
    for i in 0..3 {
        let low = a.min_nm[i].max(b.min_nm[i]);
        let high = a.max_nm[i].min(b.max_nm[i]);
        touching |= low == high;
        m.on_subject_nm[i] = low.min(a.max_nm[i]);
        m.on_reference_nm[i] = low.min(b.max_nm[i]);
        squared += i128::from((low - high).max(0)).pow(2);
    }
    let floor = squared.isqrt();
    m.distance_nm = (floor + i128::from(squared - floor * floor > floor)) as i64;
    let relation = if squared > 0 {
        Relation::Separated
    } else if touching {
        Relation::Touching
    } else {
        Relation::Penetrating
    };
    Distance::Analytic(m, relation)
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
