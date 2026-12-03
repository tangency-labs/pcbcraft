//! Convert KiCad's resolved process clearances into native aperture shapes.

use super::{LandGeometry, LayerFeature, PadShape, shape};
use crate::board::definition::MAX_OFFSET_NM;
use pcbcraft_kicad::{MAX_NM, board::ProcessClearances};

/// First board format where a written zero overrides an inherited clearance.
const EXPLICIT_ZERO: u32 = 20240202;

pub(super) fn has_explicit_zero(version: u32) -> bool {
    version >= EXPLICIT_ZERO
}

/// Effective signed mask and paste margins for one source pad.
#[derive(Clone, Copy, Default)]
pub(super) struct Clearances {
    mask_nm: i64,
    paste_nm: i64,
    paste_ratio: f64,
}

impl Clearances {
    /// Resolve each field independently from pad, footprint and then board setup.
    pub(super) fn resolve(version: u32, board: ProcessClearances, footprint: ProcessClearances, pad: ProcessClearances) -> Self {
        /// Legacy zero overrides inherit. Board setup remains the fallback in every version.
        fn effective<T: Copy + Default + PartialEq>(version: u32, board: Option<T>, footprint: Option<T>, pad: Option<T>) -> T {
            let written = |value: &T| has_explicit_zero(version) || *value != T::default();
            pad.filter(written).or_else(|| footprint.filter(written)).or(board).unwrap_or_default()
        }
        Self {
            mask_nm: effective(version, board.mask_nm, footprint.mask_nm, pad.mask_nm),
            paste_nm: effective(version, board.paste_nm, footprint.paste_nm, pad.paste_nm),
            paste_ratio: effective(version, board.paste_ratio, footprint.paste_ratio, pad.paste_ratio),
        }
    }

    /// Identify a resolved offset that changes the size of a mask aperture.
    pub(super) fn has_mask_margin(self) -> bool {
        self.mask_nm != 0
    }

    /// Flag omitted clearances only where the source pad actually has a process layer.
    pub(super) fn affects(self, layers: &[String]) -> bool {
        (self.mask_nm != 0 && layers.iter().any(|layer| layer.ends_with(".Mask")))
            || ((self.paste_nm != 0 || self.paste_ratio != 0.) && layers.iter().any(|layer| layer.ends_with(".Paste")))
    }

    /// Convert the mask opening by applying a uniform radial offset to the land.
    pub(super) fn mask(self, present: bool, inherited: bool, geometry: LandGeometry) -> Result<Option<LayerFeature>, &'static str> {
        aperture(present, inherited, geometry, self.mask_nm, 0.)
    }

    /// Convert the stencil opening by adding absolute and relative offsets per axis.
    pub(super) fn paste(self, present: bool, inherited: bool, geometry: LandGeometry) -> Result<Option<LayerFeature>, &'static str> {
        aperture(present, inherited, geometry, self.paste_nm, self.paste_ratio)
    }
}

/// Preserve layer membership and create an override only when the native default would differ.
fn aperture(present: bool, inherited: bool, mut geometry: LandGeometry, margin: i64, ratio: f64) -> Result<Option<LayerFeature>, &'static str> {
    if !present {
        return Ok(inherited.then_some(LayerFeature::Omitted));
    }
    if ratio != 0. && geometry.shape.is_polygon() {
        return Err("relative paste clearance on a custom polygon cannot be represented exactly");
    }
    let dx = edge_delta(geometry.width_nm, margin, ratio)?;
    let dy = edge_delta(geometry.height_nm, margin, ratio)?;
    if dx == 0 && dy == 0 {
        return Ok((!inherited).then(|| shape(geometry)));
    }
    if geometry.shape.needs_concave_format() {
        return Err("a nonzero clearance on a concave pad opening cannot be represented exactly");
    }
    let old_min = geometry.width_nm.min(geometry.height_nm);
    geometry.width_nm += 2 * dx;
    geometry.height_nm += 2 * dy;
    if geometry.width_nm <= 0 || geometry.height_nm <= 0 {
        return if geometry.shape.is_polygon() {
            Err("polygon erosion cannot be represented exactly")
        } else {
            Ok(inherited.then_some(LayerFeature::Omitted))
        };
    }
    if geometry.width_nm.max(geometry.height_nm) > MAX_OFFSET_NM {
        return Err("opening exceeds native pad dimensions");
    }
    match &mut geometry.shape {
        PadShape::Rectangle | PadShape::RoundedRectangle => {
            let new_min = geometry.width_nm.min(geometry.height_nm);
            geometry.corner_radius_nm = corner_radius(geometry.corner_radius_nm, [dx, dy], old_min, new_min);
            geometry.shape = if geometry.corner_radius_nm == 0 { PadShape::Rectangle } else { PadShape::RoundedRectangle };
        }
        PadShape::Polygon { stroke_nm, .. } => {
            *stroke_nm += 2 * dx;
            if *stroke_nm < 0 {
                return Err("polygon erosion past its stroke cannot be represented exactly");
            }
            if *stroke_nm > MAX_OFFSET_NM {
                return Err("opening exceeds native polygon stroke limits");
            }
        }
        PadShape::Circle | PadShape::Oval => {}
    }
    Ok(Some(shape(geometry)))
}

/// A sharp pad uses its local X offset for rounding. Uniform offsets grow or shrink an
/// existing corner directly, while asymmetric offsets retain its ratio to the smaller side.
fn corner_radius(radius: i64, [dx, dy]: [i64; 2], old_min: i64, new_min: i64) -> i64 {
    let adjusted = if radius == 0 || dx == dy { radius + dx } else { (radius as f64 * new_min as f64 / old_min as f64).round() as i64 };
    adjusted.clamp(0, new_min / 2)
}

/// Return one edge's signed delta in nanometres before expanding the full dimension.
fn edge_delta(dimension: i64, margin: i64, ratio: f64) -> Result<i64, &'static str> {
    let delta = (dimension as f64 * ratio + margin as f64).round();
    if delta.abs() > MAX_NM as f64 || !delta.is_finite() {
        return Err("clearance exceeds supported geometry limits");
    }
    Ok(delta as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        board::fabrication::Output,
        kicad_import::{self, Imported},
        persistence::{decode_packed, encode_packed},
        schematic::Point,
    };

    const SCHEMATIC: &str = r#"(kicad_sch (version 20231120) (paper "A4") (lib_symbols)
        (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (sheet_instances (path "/" (page "1"))))"#;
    const CIRCLE: &str = r#"(pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask" "F.Paste"))"#;

    /// Import one board-only footprint through the same entry point as the desktop and CLI.
    fn fixture(version: u32, setup: &str, footprint: &str, pad: &str) -> Result<Imported, crate::CommandError> {
        super::super::import(
            kicad_import::import(SCHEMATIC, "Original aperture fixture").unwrap(),
            &format!(
                r#"(kicad_pcb (version {version})
                    (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (setup {setup})
                    (gr_rect (start 0 0) (end 10 10) (stroke (width 0.05) (type default)) (layer "Edge.Cuts"))
                    (footprint "Original:Pad" (layer "F.Cu") (at 5 5) (attr board_only)
                      (property "Reference" "FID1") {footprint} {pad}))"#,
            ),
        )
    }

    /// Get the exact bytes used for the requested fabrication layer.
    fn artwork<'a>(files: &'a [Output], suffix: &str) -> &'a str {
        &files.iter().find(|file| file.name.ends_with(suffix)).unwrap().contents
    }

    /// Export through the ordinary board view.
    fn files(project: &crate::Project) -> Vec<Output> {
        project.board_view(project.board_target().unwrap()).unwrap().fabrication_outputs().unwrap()
    }

    /// The 1 mm fiducial keeps its copper diameter and gets a 2 mm mask flash after offline reopen.
    #[test]
    fn fiducial_mask_clearance_round_trips_to_gerber() {
        let pad = CIRCLE.replace("(size 1 1)", "(size 1 1) (solder_mask_margin 0.5)");
        let imported = fixture(20240108, "(pad_to_mask_clearance 0)", "", &pad).unwrap();
        assert!(!imported.report.notes().any(|(note, _)| note.contains("manufacturing settings left out")));
        let archive = encode_packed(imported.project).unwrap();
        let project = decode_packed(&archive).unwrap().project;
        assert_eq!(encode_packed(project.clone()).unwrap(), archive);
        let outputs = files(&project);
        assert!(artwork(&outputs, "-Top.gbr").contains("%ADD10C,1.000000*%"));
        let mask = artwork(&outputs, "-Mask_Top.gbr");
        assert!(mask.contains("%ADD10C,2.000000*%"));
        assert!(mask.contains("X5000000Y-5000000D03*"));
    }

    /// Match the KiCad export at each inheritance level and on both sides of the zero-format boundary.
    #[test]
    fn pad_process_clearance_precedence_and_zero() {
        let setup = "(pad_to_mask_clearance 0.1)";
        for (version, footprint, pad, diameter) in [
            (20260206, "", "", "1.200000"),
            (20260206, "(solder_mask_margin 0.2)", "", "1.400000"),
            (20260206, "(solder_mask_margin 0.2)", "(solder_mask_margin 0.3)", "1.600000"),
            (20240201, "(solder_mask_margin 0.2)", "(solder_mask_margin 0)", "1.400000"),
            (20240202, "(solder_mask_margin 0.2)", "(solder_mask_margin 0)", "1.000000"),
            (20260206, "(solder_mask_margin 0)", "", "1.000000"),
        ] {
            let pad = CIRCLE.replace("(size 1 1)", &format!("(size 1 1) {pad}"));
            let imported = fixture(version, setup, footprint, &pad).unwrap();
            assert!(artwork(&files(&imported.project), "-Mask_Top.gbr").contains(&format!("%ADD10C,{diameter}*%")));
        }
    }

    /// Paste resolves the two fields independently and combines their per-edge effects.
    #[test]
    fn paste_combines_absolute_and_relative_clearances() {
        let setup = "(pad_to_paste_clearance -0.1) (pad_to_paste_clearance_ratio -0.05)";
        let footprint = "(solder_paste_ratio -0.1)";
        let pad = CIRCLE.replace("circle", "rect").replace("(size 1 1)", "(size 2 1) (solder_paste_margin -0.05)");
        let imported = fixture(20260206, setup, footprint, &pad).unwrap();
        let outputs = files(&imported.project);
        assert!(artwork(&outputs, "-Top.gbr").contains("%ADD10R,2.000000X1.000000*%"));
        assert!(artwork(&outputs, "-Paste_Top.gbr").contains("%ADD10R,1.500000X0.700000*%"));

        let zero = pad.replace("(solder_paste_margin -0.05)", "(solder_paste_margin 0) (solder_paste_margin_ratio 0)");
        for (version, aperture) in [(20240201, "1.600000X0.700000"), (20240202, "2.000000X1.000000")] {
            let imported = fixture(version, setup, "", &zero).unwrap();
            assert!(artwork(&files(&imported.project), "-Paste_Top.gbr").contains(&format!("%ADD10R,{aperture}*%")));
        }
    }

    /// Copperless process pads keep their written opening despite nonzero board clearances.
    #[test]
    fn process_only_pads_do_not_use_clearances() {
        let setup = "(pad_to_mask_clearance 0.1) (pad_to_paste_clearance -0.1)";
        let pad = CIRCLE.replace("circle", "rect").replace("\"F.Cu\"", "");
        let imported = fixture(20260206, setup, "", &pad).unwrap();
        let outputs = files(&imported.project);
        assert!(!artwork(&outputs, "-Top.gbr").contains("D03*"));
        for layer in ["-Mask_Top.gbr", "-Paste_Top.gbr"] {
            assert!(artwork(&outputs, layer).contains("%ADD10R,1.000000X1.000000*%"));
        }
    }

    /// Verify corner radii measured in KiCad Gerbers for square, wide and tall pads.
    #[test]
    fn paste_corner_geometry_follows_kicad() {
        for (width, height, radius, margin, ratio, size, expected) in [
            (1_000_000, 1_000_000, 250_000, 0, -0.1, [800_000, 800_000], 150_000),
            (2_000_000, 1_000_000, 250_000, -50_000, -0.1, [1_500_000, 700_000], 175_000),
            (1_000_000, 2_000_000, 250_000, -50_000, -0.1, [700_000, 1_500_000], 175_000),
            (2_000_000, 1_000_000, 250_000, 50_000, 0.1, [2_500_000, 1_300_000], 325_000),
            (2_000_000, 1_000_000, 0, 0, 0.1, [2_400_000, 1_200_000], 200_000),
            (1_000_000, 2_000_000, 0, 0, 0.1, [1_200_000, 2_400_000], 100_000),
        ] {
            let land = LandGeometry {
                width_nm: width,
                height_nm: height,
                rotation: 90,
                shape: if radius == 0 { PadShape::Rectangle } else { PadShape::RoundedRectangle },
                corner_radius_nm: radius,
            };
            let Some(LayerFeature::Shape { land }) = aperture(true, true, land, margin, ratio).unwrap() else { panic!("expected aperture") };
            assert_eq!([land.geometry.width_nm, land.geometry.height_nm], size);
            assert_eq!(land.geometry.corner_radius_nm, expected);
            assert_eq!(land.geometry.rotation, 90);
        }
    }

    /// A mask opening may close completely or move to the mounting face of a back-side footprint.
    #[test]
    fn mask_clearance_preserves_omissions_and_physical_faces() {
        let closed = CIRCLE.replace("(size 1 1)", "(size 1 1) (solder_mask_margin -0.6)");
        let imported = fixture(20260206, "", "", &closed).unwrap();
        assert!(!artwork(&files(&imported.project), "-Mask_Top.gbr").contains("D03*"));

        let back = CIRCLE.replace("(size 1 1)", "(size 1 1) (solder_mask_margin 0.3)").replace("F.", "B.");
        let source = format!(
            r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))
                (gr_rect (start 0 0) (end 10 10) (stroke (width 0.05) (type default)) (layer "Edge.Cuts"))
                (footprint "Original:Back" (layer "B.Cu") (at 5 5) (attr board_only)
                    (property "Reference" "FID1") {back}))"#,
        );
        let back = super::super::import(kicad_import::import(SCHEMATIC, "Back aperture").unwrap(), &source).unwrap();
        let outputs = files(&back.project);
        assert!(!artwork(&outputs, "-Mask_Top.gbr").contains("D03*"));
        assert!(artwork(&outputs, "-Mask_Bottom.gbr").contains("%ADD10C,1.600000*%"));
    }

    /// Uniform plated pads get openings on both sides, while distinct padstack faces retain their reported source geometry.
    #[test]
    fn plated_mask_preserves_face_lands() {
        let pad = r#"(pad "1" thru_hole circle (at 0 0) (size 1.2 1.2) (drill 0.5)
            (layers "*.Cu" "*.Mask") (solder_mask_margin 0.2))"#;
        let imported = fixture(20260206, "", "", pad).unwrap();
        let outputs = files(&imported.project);
        for face in ["-Mask_Top.gbr", "-Mask_Bottom.gbr"] {
            assert!(artwork(&outputs, face).contains("%ADD10C,1.600000*%"));
        }
        let custom = format!(r#"{} (padstack (mode custom) (layer "B.Cu" (shape oval) (size 2 1.4))))"#, pad.strip_suffix(')').unwrap());
        let imported = fixture(20260206, "", "", &custom).unwrap();
        assert!(imported.report.notes().any(|(note, _)| note.contains("FID1") && note.contains("pad \"1\"") && note.contains("layered pad stack")));
        let outputs = files(&imported.project);
        assert!(artwork(&outputs, "-Mask_Top.gbr").contains("%ADD10C,1.200000*%"));
        assert!(artwork(&outputs, "-Mask_Bottom.gbr").contains("%ADD10O,2.000000X1.400000*%"));
    }

    /// Expanding a sharp rectangle rounds its mask corners, and an absolute custom-pad offset preserves the convex outline.
    #[test]
    fn offsets_respect_the_source_shape() {
        let rectangle = LandGeometry { width_nm: 1_000_000, height_nm: 1_000_000, rotation: 90, shape: PadShape::Rectangle, corner_radius_nm: 0 };
        let Some(LayerFeature::Shape { land }) = aperture(true, true, rectangle, 200_000, 0.).unwrap() else { panic!("expected aperture") };
        assert_eq!(land.geometry.shape, PadShape::RoundedRectangle);
        assert_eq!((land.geometry.width_nm, land.geometry.height_nm, land.geometry.corner_radius_nm), (1_400_000, 1_400_000, 200_000));
        assert_eq!(land.geometry.rotation, 90);

        let points = [(0, 0), (300_000, 0), (300_000, 200_000), (0, 200_000)].map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        let polygon = LandGeometry { shape: PadShape::Polygon { points: points.into(), stroke_nm: 90_000 }, ..land.geometry };
        let Some(LayerFeature::Shape { land }) = aperture(true, true, polygon.clone(), -30_000, 0.).unwrap() else { panic!("expected aperture") };
        assert_eq!(land.geometry.shape, PadShape::Polygon { points: points.into(), stroke_nm: 30_000 });
        assert!(aperture(true, true, polygon.clone(), -50_000, 0.).is_err());
        assert!(aperture(true, true, polygon, 0, -0.1).is_err());
    }

    /// Malformed setup and pad settings stop import with the relevant source record.
    #[test]
    fn malformed_process_clearances_name_the_source() {
        let board = fixture(20260206, "(pad_to_mask_clearance nan)", "", CIRCLE).err().unwrap();
        assert!(board.to_string().contains("board setup") && board.to_string().contains("pad_to_mask_clearance"));
        let pad = CIRCLE.replace("(size 1 1)", "(size 1 1) (solder_mask_margin 1) (solder_mask_margin 2)");
        let error = fixture(20260206, "", "", &pad).err().unwrap().to_string();
        assert!(error.contains("FID1") && error.contains("pad \"1\"") && error.contains("solder_mask_margin"));
    }
}
