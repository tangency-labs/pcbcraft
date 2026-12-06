//! Analytic areas for the simple lands used by mask and paste output.
use crate::board::{definition::PadShape, view::PadLand};

// Fixed-point pi (3.14159265358979). A factor of four keeps half-nanometer
// radii exact. At the supported dimensions even the scaled area times 1,000,000 fits i128.
const PI: i128 = 314_159_265_358_979;
const SCALE: i128 = 400_000_000_000_000;
const PPM: i128 = 1_000_000;
// The largest authored land can grow by one maximum expansion on each edge.
const MAX_DIMENSION: i64 = 3 * crate::board::definition::MAX_OFFSET_NM;

/// Keep full fixed-point precision through coverage division so even a one-nanometer
/// circle has 100% coverage when its opening is identical to the land.
#[derive(Clone, Copy)]
pub(super) struct Area(i128);

impl Area {
    pub(super) const ZERO: Self = Self(0);

    /// Measure the nominal pad contour, independently of its placement and Gerber encoding.
    /// The diameter of a circular land and the cap diameter of an oval use the short side.
    pub(super) fn of(land: &PadLand) -> Result<Self, String> {
        let (width, height) = land.size_nm;
        if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&height) {
            return Err("Pad opening dimensions are outside the supported range.".into());
        }
        let (w, h) = (i128::from(width), i128::from(height));
        let short = w.min(h);
        let scaled = match land.shape {
            PadShape::Rectangle => w * h * SCALE,
            PadShape::Circle => short * short * PI,
            PadShape::Oval => (w.max(h) - short) * short * SCALE + short * short * PI,
            PadShape::RoundedRectangle => {
                let diameter = 2 * i128::from(land.corner_radius_nm).clamp(0, short / 2);
                w * h * SCALE - diameter * diameter * (SCALE - PI)
            }
            PadShape::Polygon { .. } | PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                return Err("Pad opening shape is outside the supported range.".into());
            }
        };
        Ok(Self(scaled))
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
    use crate::schematic::Point;

    fn land(shape: PadShape, size_nm: (i64, i64), corner_radius_nm: i64) -> PadLand {
        let origin = Point { x_nm: 0, y_nm: 0 };
        PadLand { center: origin, corners: [origin; 4], size_nm, shape, analytic: None, corner_radius_nm, cardinal: true }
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

    /// Even sub-nm² contours keep full precision; a larger opening can exceed 100%.
    #[test]
    fn coverage_uses_unrounded_area_and_does_not_cap_at_one_hundred_percent() -> Result<(), String> {
        let tiny = Area::of(&land(PadShape::Circle, (1, 1), 0))?;
        let wider = Area::of(&land(PadShape::Circle, (3, 3), 0))?;
        let narrow = Area::of(&land(PadShape::Rectangle, (1_000_000, 2_000_000), 0))?;
        let wide = Area::of(&land(PadShape::Rectangle, (1_100_000, 2_100_000), 0))?;
        assert_eq!(tiny.coverage_ppm(tiny)?, 1_000_000);
        assert_eq!(wider.coverage_ppm(tiny)?, 9_000_000);
        assert_eq!(wide.coverage_ppm(narrow)?, 1_155_000);
        assert_eq!(Area::ZERO.coverage_ppm(narrow)?, 0);
        assert_eq!(narrow.coverage_ppm(Area::ZERO).err().as_deref(), Some("Paste coverage needs a copper land on the requested side."));
        assert_eq!(Area::of(&land(PadShape::Rectangle, (0, 1), 0)).err().as_deref(), Some("Pad opening dimensions are outside the supported range."));
        assert_eq!(
            Area::of(&land(PadShape::Rectangle, (MAX_DIMENSION + 1, 1), 0)).err().as_deref(),
            Some("Pad opening dimensions are outside the supported range.")
        );
        Ok(())
    }
}
