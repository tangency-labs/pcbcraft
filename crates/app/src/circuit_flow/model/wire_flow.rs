//! Distribute terminal currents over a connected schematic wire network for the preview.

use faer::{
    Col, Side,
    prelude::Solve,
    sparse::{SparseColMat, Triplet},
};

pub(super) struct Edge {
    pub start: usize,
    pub end: usize,
    pub length: f64,
}

/// Return the oriented current on each edge per amp entering at each supplied node.
/// Node zero absorbs the balancing current. Resistance is proportional to drawn length.
/// Only these coefficients are used for display, leaving the SPICE net equipotential.
pub(super) fn coefficients(nodes: usize, edges: &[Edge], inputs: impl Iterator<Item = usize>) -> Option<Vec<Vec<f64>>> {
    if nodes < 2 {
        return Some(inputs.map(|_| vec![0.0; edges.len()]).collect());
    }
    let conductances: Vec<_> = edges.iter().map(|edge| if edge.start == edge.end { 0.0 } else { 1.0 / edge.length }).collect();
    let mut entries = Vec::new();
    for (edge, &conductance) in edges.iter().zip(&conductances) {
        if let Some(start) = edge.start.checked_sub(1) {
            entries.push(Triplet::new(start, start, conductance));
        }
        if let Some(end) = edge.end.checked_sub(1) {
            entries.push(Triplet::new(end, end, conductance));
        }
        if edge.start != 0 && edge.end != 0 {
            entries.push(Triplet::new(edge.start.max(edge.end) - 1, edge.start.min(edge.end) - 1, -conductance));
        }
    }
    let laplacian = SparseColMat::<usize, f64>::try_new_from_triplets(nodes - 1, nodes - 1, &entries).ok()?;
    let factor = laplacian.sp_cholesky(Side::Lower).ok()?;
    Some(
        inputs
            .map(|node| {
                let mut voltage = Col::zeros(nodes - 1);
                if node != 0 {
                    voltage[node - 1] = 1.0;
                    factor.solve_in_place(&mut voltage);
                }
                let at = |node: usize| node.checked_sub(1).map_or(0.0, |index| voltage[index]);
                edges.iter().zip(&conductances).map(|(edge, &conductance)| (at(edge.start) - at(edge.end)) * conductance).collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_paths_conserve_current_and_favor_the_shorter_route() {
        let edges = [
            Edge { start: 1, end: 0, length: 1.0 },
            Edge { start: 1, end: 2, length: 2.0 },
            Edge { start: 0, end: 2, length: 1.0 },
            Edge { start: 3, end: 1, length: 1.0 },
        ];
        let result = coefficients(4, &edges, [3].into_iter()).expect("connected network");
        for (&actual, expected) in result[0].iter().zip([0.75, 0.25, -0.25, 1.0]) {
            assert!((actual - expected).abs() < 1e-12, "{actual} != {expected}");
        }
    }
}
