//! Analytic areas and perimeters for pad copper lands and resolved mask/paste openings.
use crate::board::{
    definition::{CopperBinding, PadShape, RectPad},
    pad_process::Process,
    padstack::{LandGeometry, LayerFeature},
    view::PadLand,
};
use crate::schematic::Point;
use pcbcraft_geometry::planar::{Boundary, Edge, Regions};

// Fixed-point pi (3.14159265358979). A factor of four keeps half-nanometer
// radii exact. At the supported dimensions even the scaled area times 1,000,000 fits i128.
const PI: i128 = 314_159_265_358_979;
const SCALE: i128 = 400_000_000_000_000;
const PPM: i128 = 1_000_000;
const MILLI: i128 = 1_000;
const NM2_PER_MM2: i128 = 1_000_000_000_000;
// The largest authored land can grow by one maximum expansion on each edge.
const MAX_DIMENSION: i64 = 3 * crate::board::definition::MAX_OFFSET_NM;

/// Keep full fixed-point precision through summation and coverage division so even a
/// one-nanometer circle has 100% coverage when its opening is identical to the land.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Area(i128);

impl Area {
    pub(crate) const ZERO: Self = Self(0);
    /// Exact 1 mm² threshold in fixed-point units, used by the exposed-pad heuristic.
    pub(crate) const ONE_MM2: Self = Self(NM2_PER_MM2 * SCALE);

    fn basic_dims(land: &PadLand) -> Result<(i128, i128, i128), String> {
        let (width, height) = land.size_nm;
        if !(1..=MAX_DIMENSION).contains(&width) || !(1..=MAX_DIMENSION).contains(&height) {
            return Err("Pad opening dimensions are outside the supported range.".into());
        }
        let (w, h) = (i128::from(width), i128::from(height));
        Ok((w, h, w.min(h)))
    }

    /// Resolved material takes precedence: pad-owned copper can extend even a basic shape
    /// without changing its nominal dimensions. Otherwise use fixed-point basic formulas.
    pub(crate) fn of(land: &PadLand) -> Result<Self, String> {
        if let Some(regions) = land.analytic_material() {
            return Self::of_regions(regions);
        }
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
                Err("Pad opening analytic material could not be resolved.".to_owned())
            }
            PadShape::Polygon { .. } => {
                let area = land
                    .contour()
                    .planar_region(|point| [point.x_nm, point.y_nm], 0)
                    .and_then(|regions| regions.area())
                    .map_err(|error| format!("Pad polygon area could not be resolved: {error}"))?;
                Self::from_nm2_f64(area.value_nm2)
            }
        }
    }

    fn of_regions(regions: &Regions) -> Result<Self, String> {
        let area = regions.area().map_err(|error| format!("Pad opening analytic area could not be resolved: {error}"))?;
        Self::from_nm2_f64(area.value_nm2)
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
        // Scale whole nm² as integers so a rectangular union exactly at a selection
        // threshold compares equal to the same area from the basic land formulas.
        Ok(Self(value_nm2.trunc() as i128 * SCALE + (value_nm2.fract() * SCALE as f64).round() as i128))
    }

    /// Sum disjoint opening areas before rounding once to nm² or ppm.
    pub(crate) fn checked_add(self, other: Self) -> Result<Self, String> {
        self.0.checked_add(other.0).map(Self).ok_or_else(|| "Pad opening area is out of range.".into())
    }

    /// Report nearest square nanometer, rounding a tie up.
    pub(crate) fn nm2(self) -> Result<u64, String> {
        u64::try_from((self.0 + SCALE / 2) / SCALE).map_err(|_| "Pad opening area is out of range.".into())
    }

    /// Report the covered fraction in parts per million, rounded once, ties up.
    pub(crate) fn coverage_ppm(self, copper: Self) -> Result<i128, String> {
        if copper.0 <= 0 {
            return Err("Paste coverage needs a copper land on the requested side.".into());
        }
        let scaled = self
            .0
            .checked_mul(PPM)
            .and_then(|value| value.checked_add(copper.0 / 2))
            .ok_or_else(|| "Paste coverage exceeds the report's numeric range.".to_owned())?;
        Ok(scaled / copper.0)
    }

    /// Exact integer check whether `self >= factor * other` without overflowing.
    pub(crate) fn is_at_least_multiple_of(self, other: Self, factor: i128) -> bool {
        other.0.checked_mul(factor).is_some_and(|threshold| self.0 >= threshold)
    }
}

/// Exact opening perimeter scaled by `SCALE` (so `4 * PI` is `pi * SCALE`), matching [`Area`].
/// Because both share `SCALE`, the factor cancels exactly in the area-ratio division.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Perimeter(i128);

impl Perimeter {
    /// Measure the exact contour perimeter of a resolved land or stencil aperture.
    pub(crate) fn of(land: &PadLand) -> Result<Self, String> {
        if let Some(regions) = land.analytic_material() {
            let boundaries = regions.boundaries().map_err(|error| format!("Pad opening analytic perimeter could not be resolved: {error}"))?;
            return Self::from_nm_f64(boundaries_perimeter_nm(&boundaries)?);
        }
        match &land.shape {
            PadShape::Rectangle => {
                let (w, h, _) = Area::basic_dims(land)?;
                Ok(Self(2 * (w + h) * SCALE))
            }
            PadShape::Circle => {
                let (_, _, short) = Area::basic_dims(land)?;
                Ok(Self(short * 4 * PI))
            }
            PadShape::Oval => {
                let (w, h, short) = Area::basic_dims(land)?;
                Ok(Self(2 * (w.max(h) - short) * SCALE + short * 4 * PI))
            }
            PadShape::RoundedRectangle => {
                let (w, h, short) = Area::basic_dims(land)?;
                let radius = i128::from(land.corner_radius_nm).clamp(0, short / 2);
                Ok(Self(2 * (w + h) * SCALE - 8 * radius * (SCALE - PI)))
            }
            PadShape::Compound { .. } | PadShape::ChamferedRectangle { .. } | PadShape::Trapezoid { .. } => {
                Err("Pad opening analytic material could not be resolved.".to_owned())
            }
            PadShape::Polygon { .. } => {
                let boundaries = land
                    .contour()
                    .planar_region(|point| [point.x_nm, point.y_nm], 0)
                    .and_then(|regions| regions.boundaries())
                    .map_err(|error| format!("Pad polygon perimeter could not be resolved: {error}"))?;
                Self::from_nm_f64(boundaries_perimeter_nm(&boundaries)?)
            }
        }
    }

    fn from_nm_f64(value_nm: f64) -> Result<Self, String> {
        if !value_nm.is_finite() || value_nm <= 0. {
            return Err("Pad opening perimeter is outside the supported numeric range.".into());
        }
        let scaled = (value_nm * SCALE as f64).round();
        let max = (i128::MAX / (1_000_000 * 2)) as f64;
        if !scaled.is_finite() || scaled <= 0. || scaled > max {
            return Err("Pad opening perimeter is outside the supported numeric range.".into());
        }
        Ok(Self(scaled as i128))
    }

    /// Report nearest nanometer, rounding a tie up.
    #[cfg(test)]
    pub(crate) fn nm(self) -> Result<u64, String> {
        u64::try_from((self.0 + SCALE / 2) / SCALE).map_err(|_| "Pad opening perimeter is out of range.".into())
    }
}

/// Sum exact line and circular-arc segment lengths across every outer and hole boundary loop.
fn boundaries_perimeter_nm(boundaries: &[Boundary]) -> Result<f64, String> {
    let mut total = 0.0f64;
    for boundary in boundaries {
        for edges in std::iter::once(&boundary.outer).chain(&boundary.holes) {
            if edges.is_empty() {
                continue;
            }
            for (index, edge) in edges.iter().enumerate() {
                let next = match edges[(index + 1) % edges.len()] {
                    Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
                };
                let length = match *edge {
                    Edge::Line { start_nm } => (next[0] - start_nm[0]).hypot(next[1] - start_nm[1]),
                    Edge::Arc { radius_nm, sweep_rad, .. } => radius_nm.abs() * sweep_rad.abs(),
                };
                if !length.is_finite() || length < 0.0 {
                    return Err("Pad opening boundary length is not finite.".into());
                }
                total += length;
            }
        }
    }
    if total <= 0.0 || !total.is_finite() {
        return Err("Pad opening perimeter must be positive.".into());
    }
    Ok(total)
}

/// Exact stencil aperture area-ratio check against `min_per_mille / 1000` (strictly greater).
/// Returns `Ok(Some(floored_per_mille))` if and only if the exact real ratio is less than or equal
/// to `min_per_mille / 1000`, using exact `i128` cross-multiplication before flooring so exact
/// equality (such as `0.660`) fails while any ratio strictly above it (such as `0.6605`) passes.
pub(crate) fn undersized_area_ratio_per_mille(
    area: Area,
    perimeter: Perimeter,
    stencil_thickness_nm: u32,
    min_per_mille: u32,
) -> Result<Option<i64>, String> {
    if perimeter.0 <= 0 || stencil_thickness_nm == 0 {
        return Err("Area ratio requires a positive opening perimeter and stencil thickness.".into());
    }
    let wall = perimeter.0.checked_mul(i128::from(stencil_thickness_nm)).ok_or("Aperture wall area exceeds numeric range.")?;
    let scaled_area = area.0.checked_mul(MILLI).ok_or("Opening area exceeds numeric range.")?;
    let threshold = wall.checked_mul(i128::from(min_per_mille)).ok_or("Area ratio limit exceeds numeric range.")?;
    if scaled_area > threshold {
        return Ok(None);
    }
    let ratio = scaled_area / wall;
    Ok(Some(i64::try_from(ratio).unwrap_or(i64::MAX)))
}

/// Exact fixed-point stencil area-ratio check for a basic aperture shape (`Rectangle`,
/// `RoundedRectangle`, `Oval`, or `Circle`) placed at the origin.
pub(crate) fn undersized_basic_area_ratio_per_mille(geometry: &LandGeometry, stencil_thickness_nm: u32, min_per_mille: u32) -> Option<i64> {
    let placed = geometry.place(Point { x_nm: 0, y_nm: 0 }, &|point| point);
    let area = Area::of(&placed).ok()?;
    let perimeter = Perimeter::of(&placed).ok()?;
    undersized_area_ratio_per_mille(area, perimeter, stencil_thickness_nm, min_per_mille).ok()?
}

/// Resolved mounting-face copper area and total paste area for one authored definition pad.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefinitionPaste {
    pub(crate) copper: Area,
    /// Total paste area across all resolved openings, summed at full fixed-point precision.
    pub(crate) total_paste: Area,
    /// Number of explicit split paste windows (`mounting_paste_openings`) summed into `total_paste`.
    pub(crate) explicit_window_count: usize,
}

/// Resolve a footprint definition pad's mounting-face copper area and paste openings using the
/// same precedence as fabrication and `pcb.inspect_pad_openings`:
/// 1. Through-hole / `AllCopper` pads receive no default paste (`Ok(None)`).
/// 2. Invalid surface pads, unmeasurable projected contours, or invalid inherited footprint
///    processes are skipped (`Ok(None)`) so structural library checks still run on unpublished drafts.
/// 3. Explicit `pad_stack.mounting_paste_openings` (windowed stencil).
/// 4. Explicit `pad_stack.mounting_paste` (`Shape` or `Omitted`).
/// 5. Inherited process paste margin / ratio (`pad.process` over `footprint_process`).
/// 6. Default 1:1 paste matching the base land, without pad-owned copper artwork.
pub(crate) fn definition_paste(
    pad: &RectPad,
    footprint_process: Option<Process>,
    outlines: &[Vec<Point>],
) -> Result<Option<DefinitionPaste>, String> {
    if pad.copper != CopperBinding::ComponentSide || pad.drill_nm.is_some() || pad.plated_slot.is_some() {
        return Ok(None);
    }
    // Library checks also accept structurally decoded, unpublished documents. Skip invalid
    // pad geometry rather than aborting structural rules or counting overlapping windows.
    if !pad.valid() {
        return Ok(None);
    }
    let Some(copper_offset) = pad.mounting_land() else {
        return Ok(None);
    };
    let identity = |point| point;
    let Some(copper_placed) = copper_offset.place(pad.center, &identity) else {
        return Ok(None);
    };
    let Ok(base) = Area::of(&copper_placed) else {
        return Ok(None);
    };
    let copper = if outlines.is_empty() {
        base
    } else {
        let Ok(united) = copper_placed.copper_union(outlines.iter().map(Vec::as_slice)) else {
            return Ok(None);
        };
        if united.region_count() != 1 {
            return Ok(None);
        }
        let Ok(area) = Area::of_regions(&united) else {
            return Ok(None);
        };
        area
    };

    if let Some(stack) = &pad.pad_stack {
        let authored_windows = stack.paste_openings(true);
        if !authored_windows.is_empty() {
            let mut total_paste = Area::ZERO;
            for window in authored_windows {
                let Some(placed) = window.place(pad.center, &identity) else {
                    return Ok(None);
                };
                let Ok(area) = Area::of(&placed) else {
                    return Ok(None);
                };
                total_paste = total_paste.checked_add(area)?;
            }
            return Ok(Some(DefinitionPaste { copper, total_paste, explicit_window_count: authored_windows.len() }));
        }
        if let Some(feature) = &stack.mounting_paste {
            return match feature {
                LayerFeature::Omitted => Ok(Some(DefinitionPaste { copper, total_paste: Area::ZERO, explicit_window_count: 0 })),
                LayerFeature::Shape { land } => {
                    let Some(placed) = land.place(pad.center, &identity) else {
                        return Ok(None);
                    };
                    let Ok(total_paste) = Area::of(&placed) else {
                        return Ok(None);
                    };
                    Ok(Some(DefinitionPaste { copper, total_paste, explicit_window_count: 0 }))
                }
            };
        }
    }

    if footprint_process.is_some_and(|process| !process.valid()) {
        return Ok(None);
    }
    let effective_process = pad.process.unwrap_or_default().inherit(footprint_process.unwrap_or_default());
    let Ok(derived) = effective_process.derived_aperture(pad, true, true) else {
        return Ok(None);
    };
    if let Some(derived) = derived {
        return match derived {
            None => Ok(Some(DefinitionPaste { copper, total_paste: Area::ZERO, explicit_window_count: 0 })),
            Some(land) => {
                let Some(placed) = land.place(pad.center, &identity) else {
                    return Ok(None);
                };
                let Ok(total_paste) = Area::of(&placed) else {
                    return Ok(None);
                };
                Ok(Some(DefinitionPaste { copper, total_paste, explicit_window_count: 0 }))
            }
        };
    }

    Ok(Some(DefinitionPaste { copper, total_paste: base, explicit_window_count: 0 }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::compound_pad::{Anchor, CompoundPad, Primitive};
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
        assert_eq!(Area::of(&land(PadShape::Rectangle, (0, 1), 0)).err().as_deref(), Some("Pad opening dimensions are outside the supported range."));
        assert_eq!(
            Area::of(&land(PadShape::Rectangle, (MAX_DIMENSION + 1, 1), 0)).err().as_deref(),
            Some("Pad opening dimensions are outside the supported range.")
        );
        Ok(())
    }

    /// Exact contour perimeters and floored area ratios for rectangles, rounded rectangles,
    /// circles, ovals and polygons.
    #[test]
    fn perimeters_and_area_ratios_match_exact_geometry() -> Result<(), String> {
        let rect = land(PadShape::Rectangle, (200_000, 200_000), 0);
        assert_eq!(Perimeter::of(&rect)?.nm()?, 800_000);
        // 0.2 x 0.2 mm at 0.12 mm stencil thickness: 0.04 / (0.8 * 0.12) = 0.4166... -> floored 416.
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&rect)?, Perimeter::of(&rect)?, 120_000, 660)?, Some(416));
        // Same window at 0.08 mm stencil thickness: 0.04 / (0.8 * 0.08) = 0.625 -> exact 625.
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&rect)?, Perimeter::of(&rect)?, 80_000, 660)?, Some(625));
        // Strict > 0.660 boundary: exact 0.660 fails (660), 1 nm wider passes (None).
        let exact_125 = land(PadShape::Rectangle, (330_000, 330_000), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&exact_125)?, Perimeter::of(&exact_125)?, 125_000, 660)?, Some(660));
        let above_125 = land(PadShape::Rectangle, (330_001, 330_001), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&above_125)?, Perimeter::of(&above_125)?, 125_000, 660)?, None);
        let exact_120 = land(PadShape::Rectangle, (316_800, 316_800), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&exact_120)?, Perimeter::of(&exact_120)?, 120_000, 660)?, Some(660));
        let above_120 = land(PadShape::Rectangle, (316_801, 316_801), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&above_120)?, Perimeter::of(&above_120)?, 120_000, 660)?, None);
        let exact_circle = land(PadShape::Circle, (330_000, 330_000), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&exact_circle)?, Perimeter::of(&exact_circle)?, 125_000, 660)?, Some(660));
        let above_circle = land(PadShape::Circle, (330_001, 330_001), 0);
        assert_eq!(undersized_area_ratio_per_mille(Area::of(&above_circle)?, Perimeter::of(&above_circle)?, 125_000, 660)?, None);

        let circle = land(PadShape::Circle, (1_000_000, 1_000_000), 0);
        assert_within_per_mille(Perimeter::of(&circle)?.nm()?, std::f64::consts::PI * 1_000_000., "circle perimeter");

        let oval = land(PadShape::Oval, (1_000_000, 2_000_000), 0);
        assert_within_per_mille(Perimeter::of(&oval)?.nm()?, 2_000_000. + std::f64::consts::PI * 1_000_000., "oval perimeter");

        let rounded = land(PadShape::RoundedRectangle, (1_000_000, 2_000_000), 100_000);
        assert_within_per_mille(Perimeter::of(&rounded)?.nm()?, 6_000_000. - (8. - 2. * std::f64::consts::PI) * 100_000., "rounded rect perimeter");

        let triangle = PadShape::Polygon {
            points: Arc::from([Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }, Point { x_nm: 0, y_nm: 4_000_000 }]),
            stroke_nm: 0,
        };
        assert_within_per_mille(Perimeter::of(&analytic_land(triangle, 6_000_000, 8_000_000))?.nm()?, 12_000_000., "3-4-5 triangle perimeter");
        Ok(())
    }
}
