//! Round material offset by exact swept bands of existing line and circle boundaries.

use super::{Operation, Region2, Regions, invalid, stroke};
use crate::{ErrorCode, GeometryError, Result};
use pcbcraft_units::NM_PER_MM;
use solidcore_record::Seg2;
use std::f64::consts::TAU;

/// Dilation unites the original material with the radius neighborhood of its boundary.
/// Erosion removes that same neighborhood from the original material. The inner and
/// outer boundaries can be treated alike, independent of their winding or ownership.
/// Every band is constructed in the source millimeter geometry. An unsupported segment
/// or Boolean refusal returns an error without replacing the input with partial material.
pub(super) fn offset(material: &Regions, distance_nm: f64) -> Result<Regions> {
    if !distance_nm.is_finite() {
        return Err(invalid("material offset requires a finite distance"));
    }
    if material.is_empty() || distance_nm == 0. {
        return Ok(material.clone());
    }
    let half = distance_nm.abs() / NM_PER_MM as f64;
    let mut bands = Vec::new();
    for segment in material.regions.iter().flat_map(Region2::loops).flat_map(|boundary| &boundary.segs) {
        match *segment {
            Seg2::Line { a, b } => bands.push(stroke::line_stroke(a, b, half)?),
            Seg2::Arc { center, radius, sweep, .. } if sweep.abs() == TAU => bands.push(stroke::ring(center, radius, half)?),
            Seg2::Arc { center, radius, start, sweep } => {
                bands.push(stroke::circular_stroke(center, radius * NM_PER_MM as f64, start, sweep, distance_nm.abs())?);
            }
            _ => return Err(GeometryError::new(ErrorCode::OperationFailed, "analytic material offset requires line and circular arc boundaries")),
        }
    }
    if distance_nm > 0. {
        bands.insert(0, material.clone());
        return Regions::union_all(&bands);
    }
    if let Some(material) = material.difference_many(&bands) {
        return Ok(material);
    }
    material.boolean(&Regions::union_all(&bands)?, Operation::Difference)
}

#[cfg(test)]
mod tests {
    use super::super::Vec2;
    use super::*;

    #[test]
    fn ring_and_anchor_offset_preserves_the_hole_and_both_side_bands() {
        let ring = Regions::circular_ring([600_000, 0], 600_000., 80_000.).unwrap();
        let anchor = Regions::rounded_core(&[[0, 0]], 100_000.).unwrap();
        let original = ring.boolean(&anchor, Operation::Union).unwrap();
        let expanded = offset(&original, 30_000.).unwrap();
        let eroded = offset(&original, -30_000.).unwrap();
        for material in [&original, &expanded, &eroded] {
            assert_eq!(material.contains([600_000, 0]).unwrap(), Some(false));
            assert_eq!(material.boundaries().unwrap().iter().map(|face| face.holes.len()).sum::<usize>(), 1);
        }
        for x in [1_100_000, 1_300_000] {
            assert_eq!(original.contains([x, 0]).unwrap(), Some(false));
            assert_eq!(expanded.contains([x, 0]).unwrap(), Some(true));
        }
        for x in [1_135_000, 1_265_000] {
            assert_eq!(original.contains([x, 0]).unwrap(), Some(true));
            assert_eq!(eroded.contains([x, 0]).unwrap(), Some(false));
        }
        assert_eq!(eroded.contains([1_200_000, 0]).unwrap(), Some(true));
    }

    #[test]
    fn raw_line_band_does_not_round_fractional_endpoints() {
        let a = Vec2::new(0.000_000_5, 0.);
        let b = Vec2::new(1.000_000_5, 0.);
        let band = stroke::line_stroke(a, b, 0.125).unwrap();
        let [outer] = band.boundaries().unwrap().try_into().unwrap();
        assert!(outer.outer.iter().any(|edge| matches!(edge, super::super::Edge::Arc { center_nm, .. } if (center_nm[0] - 0.5).abs() < 1e-9)));
    }
}
