//! Analytic areas for pad copper lands and resolved mask/paste openings.
use crate::board::{definition::PadShape, view::PadLand};

// Fixed-point pi (3.14159265358979). A factor of four keeps half-nanometer
// radii exact. At the supported dimensions even the scaled area times 1,000,000 fits i128.
const PI: i128 = 314_159_265_358_979;
const SCALE: i128 = 400_000_000_000_000;
const PPM: i128 = 1_000_000;
// The largest authored land can grow by one maximum expansion on each edge.
const MAX_DIMENSION: i64 = 3 * crate::board::definition::MAX_OFFSET_NM;

/// Keep full fixed-point precision through summation and coverage division so even a
/// one-nanometer circle has 100% coverage when its opening is identical to the land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Area(i128);

impl Area {
    pub(super) const ZERO: Self = Self(0);

    fn basic_dims(land: &PadLand) -> Result<(i128, i128, i128), String> {
        let (width, height) = land.size_nm;
        if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&height) {
            return Err("Pad opening dimensions are outside the supported range.".into());
        }
        let (w, h) = (i128::from(width), i128::from(height));
        Ok((w, h, w.min(h)))
    }

    /// Measure the nominal pad contour, independently of its placement and Gerber encoding.
    /// Basic shapes use exact fixed-point integer formulas; analytic and polygonal shapes use
    /// `pcbcraft_geometry::planar::Regions::area()`.
    pub(super) fn of(land: &PadLand) -> Result<Self, String> {
        match &land.shape {
            PadShape::Rectangle => {
                let (w, h, _) = Self::basic_dims(land)?;
                Ok(Self(w * h * SCALE))
            }
            PadShape::Circle => {
                let (_, _, short) = Self::basic_dims(land)?;
                Ok(Self(short * short * PI))
            }
            PadShape::Oval => {
                let (w, h, short) = Self::basic_dims(land)?;
                Ok(Self((w.max(h) - short) * short * SCALE + short * short * PI))
            }
            PadShape::RoundedRectangle => {
                let (w, h, short) = Self::basic_dims(land)?;
                let diameter = 2 * i128::from(land.corner_radius_nm).clamp(0, short / 2);
                Ok(Self(w * h * SCALE - diameter * diameter * (SCALE - PI)))
            }
            PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                let regions = land.analytic_material().ok_or_else(|| "Pad opening analytic material could not be resolved.".to_owned())?;
                let area = regions.area().map_err(|error| format!("Pad opening analytic area could not be resolved: {error}"))?;
                Self::from_nm2_f64(area.value_nm2)
            }
            PadShape::Polygon { .. } => {
                let area = if let Some(regions) = land.analytic_material() {
                    regions.area()
                } else {
                    land.contour().planar_region(|point| [point.x_nm, point.y_nm], 0).and_then(|regions| regions.area())
                }
                .map_err(|error| format!("Pad polygon area could not be resolved: {error}"))?;
                Self::from_nm2_f64(area.value_nm2)
            }
        }
    }

    /// Convert a planar kernel area in square nanometers into fixed-point representation.
    fn from_nm2_f64(value_nm2: f64) -> Result<Self, String> {
        if !value_nm2.is_finite() || value_nm2 < 0. {
            return Err("Pad opening area is outside the supported numeric range.".into());
        }
        let scaled = (value_nm2 * SCALE as f64).round();
        let max = (i128::MAX / (PPM * 2)) as f64;
        if !scaled.is_finite() || scaled > max {
            return Err("Pad opening area is outside the supported numeric range.".into());
        }
        Ok(Self(scaled as i128))
    }

    /// Sum disjoint opening areas before rounding once to nm² or ppm.
    pub(super) fn checked_add(self, other: Self) -> Result<Self, String> {
        self.0.checked_add(other.0).map(Self).ok_or_else(|| "Pad opening area is out of range.".into())
    }

    /// Report nearest square nanometer, rounding a tie up.
    pub(super) fn nm2(self) -> Result<u64, String> {
        u64::try_from((self.0 + SCALE / 2) / SCALE).map_err(|_| "Pad opening area is out of range.".into())
    }

    /// Report the covered fraction in parts per million, rounded once, ties up.
    pub(super) fn coverage_ppm(self, copper: Self) -> Result<u64, String> {
        if copper.0 <= 0 {
            return Err("Paste coverage needs a copper land on the requested side.".into());
        }
        let scaled = self
            .0
            .checked_mul(PPM)
            .and_then(|value| value.checked_add(copper.0 / 2))
            .ok_or_else(|| "Paste coverage exceeds the report's numeric range.".to_owned())?;
        u64::try_from(scaled / copper.0).map_err(|_| "Paste coverage exceeds the report's numeric range.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{
        compound_pad::{Anchor, CompoundPad, Primitive},
        padstack::LandGeometry,
    };
    use crate::schematic::Point;
    use std::sync::Arc;

    fn land(shape: PadShape, size_nm: (i64, i64), corner_radius_nm: i64) -> PadLand {
        let origin = Point { x_nm: 0, y_nm: 0 };
        PadLand { center: origin, corners: [origin; 4], size_nm, shape, analytic: None, corner_radius_nm, cardinal: true }
    }

    fn analytic_land(shape: PadShape, width_nm: i64, height_nm: i64) -> PadLand {
        LandGeometry { width_nm, height_nm, rotation: 0, shape, corner_radius_nm: 0 }.place(Point { x_nm: 0, y_nm: 0 }, &|p| p)
    }

    fn assert_within_per_mille(actual: u64, expected: f64, label: &str) {
        let rel = (actual as f64 - expected).abs() / expected.max(1.);
        assert!(rel < 1e-3, "{label}: actual {actual} vs expected {expected:.1} (rel err {rel:.6})");
    }

    /// Each simple land is measured analytically, not by the Gerber polygon approximation.
    #[test]
    fn areas_use_exact_contours_before_rounding() -> Result<(), String> {
        for (shape, size, radius, expected) in [
            (PadShape::Rectangle, (1_000_000, 2_000_000), 0, 2_000_000_000_000),
            (PadShape::Circle, (1_000_000, 1_000_000), 0, 785_398_163_397),
            (PadShape::Oval, (1_000_000, 2_000_000), 0, 1_785_398_163_397),
            (PadShape::RoundedRectangle, (1_000_000, 2_000_000), 100_000, 1_991_415_926_536),
            (PadShape::RoundedRectangle, (1_000_000, 2_000_000), 0, 2_000_000_000_000),
        ] {
            assert_eq!(Area::of(&land(shape, size, radius))?.nm2()?, expected);
        }
        Ok(())
    }

    /// All four non-basic shapes (`Polygon`, `ChamferedRectangle`, `Trapezoid`, `Compound`)
    /// compute exact planar areas rather than bounding-box approximations.
    #[test]
    fn analytic_and_polygon_shapes_match_hand_areas() -> Result<(), String> {
        // 1. Convex polygon with zero stroke: right triangle legs 1 mm x 2 mm -> 1_000_000_000_000 nm².
        let triangle = PadShape::Polygon {
            points: Arc::from([Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 1_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 2_000_000 }]),
            stroke_nm: 0,
        };
        assert_within_per_mille(Area::of(&analytic_land(triangle, 2_000_000, 4_000_000))?.nm2()?, 1_000_000_000_000., "triangle");

        // 2. Convex polygon with positive stroke: 1 mm square stroked by 200 µm (r = 100 µm).
        // Steiner's formula: 1e12 + 4e6 * 1e5 + pi * (1e5)^2 = 1_431_415_926_536 nm².
        let stroked_square = PadShape::Polygon {
            points: Arc::from([
                Point { x_nm: -500_000, y_nm: -500_000 },
                Point { x_nm: 500_000, y_nm: -500_000 },
                Point { x_nm: 500_000, y_nm: 500_000 },
                Point { x_nm: -500_000, y_nm: 500_000 },
            ]),
            stroke_nm: 200_000,
        };
        assert_within_per_mille(
            Area::of(&analytic_land(stroked_square, 1_200_000, 1_200_000))?.nm2()?,
            1_000_000_000_000. + 4_000_000. * 100_000. + std::f64::consts::PI * 100_000_f64.powi(2),
            "stroked square",
        );

        // 3. Concave simple polygon (L-shape): 2x2 mm minus 1x1 mm corner = 3_000_000_000_000 nm².
        let l_shape = PadShape::Polygon {
            points: Arc::from([
                Point { x_nm: 0, y_nm: 0 },
                Point { x_nm: 2_000_000, y_nm: 0 },
                Point { x_nm: 2_000_000, y_nm: 1_000_000 },
                Point { x_nm: 1_000_000, y_nm: 1_000_000 },
                Point { x_nm: 1_000_000, y_nm: 2_000_000 },
                Point { x_nm: 0, y_nm: 2_000_000 },
            ]),
            stroke_nm: 0,
        };
        assert_within_per_mille(Area::of(&analytic_land(l_shape, 4_000_000, 4_000_000))?.nm2()?, 3_000_000_000_000., "concave L");

        // 4. ChamferedRectangle: 1 mm x 2 mm, 25% chamfer (250 µm) on one corner, no rounding.
        // Area = 2e12 - 0.5 * (250_000)^2 = 1_968_750_000_000 nm².
        let chamfered = PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 250_000, chamfered: [true, false, false, false], offset_nm: 0 };
        assert_within_per_mille(Area::of(&analytic_land(chamfered, 1_000_000, 2_000_000))?.nm2()?, 1_968_750_000_000., "chamfered");

        // 5. Trapezoid: 1 mm x 2 mm with delta_nm = [0, 200_000] (opposite edges differ by 200 µm,
        // mean height stays 2 mm, so area stays 2_000_000_000_000 nm²).
        let trapezoid = PadShape::Trapezoid { delta_nm: [0, 200_000], offset_nm: 0 };
        assert_within_per_mille(Area::of(&analytic_land(trapezoid, 1_000_000, 2_000_000))?.nm2()?, 2_000_000_000_000., "trapezoid");

        // 6. Compound: 1 mm x 1 mm rectangular anchor plus a 1.1 mm x 0.5 mm wing overlapping
        // 0.1 mm on +X (net added area 1.0 mm x 0.5 mm) -> 1.5e12 nm².
        let compound = PadShape::Compound {
            geometry: Arc::new(CompoundPad {
                anchor: Anchor::Rectangle,
                primitives: vec![Primitive::Polygon {
                    points: vec![
                        Point { x_nm: 400_000, y_nm: -250_000 },
                        Point { x_nm: 1_500_000, y_nm: -250_000 },
                        Point { x_nm: 1_500_000, y_nm: 250_000 },
                        Point { x_nm: 400_000, y_nm: 250_000 },
                    ],
                    stroke_nm: 0,
                    filled: true,
                }],
            }),
            offset_nm: 0,
            paste_anchor_height_nm: None,
        };
        assert_within_per_mille(Area::of(&analytic_land(compound, 1_000_000, 1_000_000))?.nm2()?, 1_500_000_000_000., "compound");
        Ok(())
    }

    /// Even sub-nm² contours keep full precision; a larger opening can exceed 100%,
    /// and multiple windows sum before rounding.
    #[test]
    fn coverage_uses_unrounded_area_and_does_not_cap_at_one_hundred_percent() -> Result<(), String> {
        let tiny = Area::of(&land(PadShape::Circle, (1, 1), 0))?;
        let wider = Area::of(&land(PadShape::Circle, (3, 3), 0))?;
        let narrow = Area::of(&land(PadShape::Rectangle, (1_000_000, 2_000_000), 0))?;
        let wide = Area::of(&land(PadShape::Rectangle, (1_100_000, 2_100_000), 0))?;
        let window = Area::of(&land(PadShape::Rectangle, (400_000, 800_000), 0))?;
        let two_windows = window.checked_add(window)?;
        assert_eq!(tiny.coverage_ppm(tiny)?, 1_000_000);
        assert_eq!(wider.coverage_ppm(tiny)?, 9_000_000);
        assert_eq!(wide.coverage_ppm(narrow)?, 1_155_000);
        assert_eq!(two_windows.nm2()?, 640_000_000_000);
        assert_eq!(two_windows.coverage_ppm(narrow)?, 320_000);
        assert_eq!(Area::ZERO.coverage_ppm(narrow)?, 0);
        assert_eq!(narrow.coverage_ppm(Area::ZERO).err().as_deref(), Some("Paste coverage needs a copper land on the requested side."));
        assert_eq!(
            Area::of(&land(PadShape::Rectangle, (0, 1), 0)).err().as_deref(),
            Some("Pad opening dimensions are outside the supported range.")
        );
        assert_eq!(
            Area::of(&land(PadShape::Rectangle, (MAX_DIMENSION + 1, 1), 0)).err().as_deref(),
            Some("Pad opening dimensions are outside the supported range.")
        );
        Ok(())
    }
}
