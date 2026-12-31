//! Convert KiCad's resolved process clearances into native aperture shapes.

use super::{LandGeometry, LayerFeature, shape};
use crate::board::{
    definition::{MAX_OFFSET_NM, PadShape},
    pad_process::{edge_delta, offset_aperture},
};
use pcbcraft_kicad::board::ProcessClearances;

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

    /// A relative offset needs the source anchor even when copper can use a simpler shape.
    pub(super) fn has_relative_paste(self) -> bool {
        self.paste_ratio != 0.
    }

    /// A negative mask margin cannot erode beyond half the written custom anchor.
    pub(super) fn clamp_custom_mask(&mut self, [width, height]: [i64; 2]) {
        self.mask_nm = self.mask_nm.max(-width.min(height) / 2);
    }

    /// Identify a resolved offset that changes the size of a mask aperture.
    pub(super) fn has_mask_margin(self) -> bool {
        self.mask_nm != 0
    }

    /// Signed mask margin added to each side of the written pad size; negative values shrink it.
    pub(super) fn mask_margin_nm(self) -> i64 {
        self.mask_nm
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

    /// KiCad applies a single radial delta to a custom outline, with relative
    /// clearance measured from the written anchor width.
    pub(super) fn custom_circle_paste(
        self,
        present: bool,
        inherited: bool,
        geometry: LandGeometry,
        anchor_width_nm: i64,
    ) -> Result<Option<LayerFeature>, &'static str> {
        if !present {
            return Ok(inherited.then_some(LayerFeature::Omitted));
        }
        let margin = edge_delta(anchor_width_nm, self.paste_nm, self.paste_ratio)?;
        aperture(true, inherited, geometry, margin, 0.0)
    }

    /// Convert the stencil outline using the source shape's dimensional or radial convention.
    pub(super) fn paste(self, present: bool, inherited: bool, mut geometry: LandGeometry) -> Result<Option<LayerFeature>, &'static str> {
        if !present {
            return aperture(present, inherited, geometry, self.paste_nm, self.paste_ratio);
        }
        match &geometry.shape {
            PadShape::ChamferedRectangle { .. } => {
                let dx = edge_delta(geometry.width_nm, self.paste_nm, self.paste_ratio)?;
                let dy = edge_delta(geometry.height_nm, self.paste_nm, self.paste_ratio)?;
                if dx == dy && dx >= 0 {
                    return aperture(true, inherited, geometry, dx, 0.);
                }
                // Asymmetric margins resize the source shape before its corner ratios
                // turn into physical dimensions. The original copper land stays pinned.
                geometry.width_nm += 2 * dx;
                geometry.height_nm += 2 * dy;
                if geometry.width_nm <= 0 || geometry.height_nm <= 0 {
                    return Ok(inherited.then_some(LayerFeature::Omitted));
                }
                if geometry.width_nm.max(geometry.height_nm) > MAX_OFFSET_NM {
                    return Err("opening exceeds native pad dimensions");
                }
                Ok(Some(shape(geometry)))
            }
            PadShape::Compound { geometry: compound, .. }
                if self.paste_ratio != 0.
                    && geometry.width_nm != geometry.height_nm
                    && compound.anchor == crate::board::compound_pad::Anchor::Rectangle =>
            {
                let dx = edge_delta(geometry.width_nm, self.paste_nm, self.paste_ratio)?;
                let dy = edge_delta(geometry.height_nm, self.paste_nm, self.paste_ratio)?;
                let height = geometry.height_nm + 2 * dy;
                if dx < 0 && dy > dx && geometry.width_nm + 2 * dx > 0 && height > 0 {
                    if height > MAX_OFFSET_NM {
                        return Err("opening exceeds native pad dimensions");
                    }
                    geometry.shape = PadShape::Compound { geometry: compound.clone(), offset_nm: dx, paste_anchor_height_nm: Some(height) };
                    geometry
                        .shape
                        .analytic_material([geometry.width_nm, geometry.height_nm])
                        .map_err(|_| "compound paste opening cannot be resolved at native precision")?;
                    return Ok(Some(shape(geometry)));
                }
                aperture(true, inherited, geometry, dx, 0.)
            }
            PadShape::Trapezoid { .. } => {
                let dx = edge_delta(geometry.width_nm, self.paste_nm, self.paste_ratio)?;
                let dy = edge_delta(geometry.height_nm, self.paste_nm, self.paste_ratio)?;
                if geometry.width_nm + 2 * dx <= 0 || geometry.height_nm + 2 * dy <= 0 {
                    return Ok(inherited.then_some(LayerFeature::Omitted));
                }
                // The native trapezoid follows the X delta once both dimensions are open.
                aperture(true, inherited, geometry, dx, 0.)
            }
            _ => aperture(true, inherited, geometry, self.paste_nm, self.paste_ratio),
        }
    }
}

/// Preserve membership and write an override when the default opening would differ.
fn aperture(present: bool, inherited: bool, geometry: LandGeometry, margin: i64, ratio: f64) -> Result<Option<LayerFeature>, &'static str> {
    if !present {
        return Ok(inherited.then_some(LayerFeature::Omitted));
    }
    match offset_aperture(geometry.clone(), margin, ratio)? {
        Some(opening) if !inherited || opening != geometry => Ok(Some(shape(opening))),
        None if inherited => Ok(Some(LayerFeature::Omitted)),
        _ => Ok(None),
    }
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

    /// Compare the aperture conventions seen in a KiCad 10.0.8 Gerber export.
    #[test]
    fn mask_uses_the_custom_anchor_and_paste_resizes_or_closes() {
        let mut margin = Clearances { mask_nm: -400_000, ..Clearances::default() };
        margin.clamp_custom_mask([400_000, 400_000]);
        let circle = LandGeometry { width_nm: 2_100_000, height_nm: 2_100_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
        let Some(LayerFeature::Shape { land }) = margin.mask(true, true, circle).unwrap() else { panic!("missing custom mask") };
        assert_eq!((land.geometry.width_nm, land.geometry.height_nm), (1_700_000, 1_700_000));

        let chamfer = LandGeometry {
            width_nm: 4_000_000,
            height_nm: 4_000_000,
            rotation: 0,
            corner_radius_nm: 0,
            shape: PadShape::ChamferedRectangle { rounding_ppm: 0, chamfer_ppm: 250_000, chamfered: [true, false, true, false], offset_nm: 0 },
        };
        let margin = Clearances { paste_nm: -500_000, ..Clearances::default() };
        let Some(LayerFeature::Shape { land }) = margin.paste(true, true, chamfer).unwrap() else { panic!("missing resized paste") };
        assert_eq!((land.geometry.width_nm, land.geometry.height_nm), (3_000_000, 3_000_000));
        assert!(matches!(land.geometry.shape, PadShape::ChamferedRectangle { offset_nm: 0, .. }));

        let trapezoid = LandGeometry {
            width_nm: 8_000_000,
            height_nm: 2_000_000,
            rotation: 0,
            corner_radius_nm: 0,
            shape: PadShape::Trapezoid { delta_nm: [1_000_000, 0], offset_nm: 0 },
        };
        let margin = Clearances { paste_nm: -2_000_000, paste_ratio: 0.25, ..Clearances::default() };
        assert_eq!(margin.paste(true, true, trapezoid).unwrap(), Some(LayerFeature::Omitted));
    }

    #[test]
    fn relative_paste_uses_the_plotted_tapered_pad_conventions() {
        // An independent KiCad plot uses the width for trapezoid offsets and
        // resizes chamfered pads on each axis, including their corner geometry.
        for (kind, details, ratio, reference_size, reference_margin) in [
            ("trapezoid", "(rect_delta 1 0)", 0.1, "4 2", 0.45),
            ("trapezoid", "(rect_delta 0 0.5)", -0.1, "4 2", -0.35),
            ("roundrect", "(roundrect_rratio 0) (chamfer_ratio 0.25) (chamfer top_left bottom_right)", 0.1, "4.9 2.5", 0.0),
            ("roundrect", "(roundrect_rratio 0.15) (chamfer_ratio 0.25) (chamfer top_left bottom_right)", -0.1, "3.3 1.7", 0.0),
        ] {
            let pad = |size, ratio, margin| {
                format!(
                    r#"(pad "1" smd {kind} (at 0 0) (size {size}) {details} (layers "F.Cu" "F.Paste")
                (solder_paste_margin_ratio {ratio}) (solder_paste_margin {margin}))"#
                )
            };
            let source = fixture(20260206, "", "", &pad("4 2", ratio, 0.05)).unwrap();
            let expected = fixture(20260206, "", "", &pad(reference_size, 0., reference_margin)).unwrap();
            let archive = encode_packed(source.project).unwrap();
            let source = decode_packed(&archive).unwrap().project;
            assert_eq!(artwork(&files(&source), "-Paste_Top.gbr"), artwork(&files(&expected.project), "-Paste_Top.gbr"), "{details}");
        }
    }

    #[test]
    fn compound_relative_paste_preserves_the_eroded_outline_and_resized_anchor() {
        use crate::board::setup::Side;

        let pad = |size, ratio, margin| {
            format!(
                r#"(pad "1" smd custom (at 0 0) (size {size}) (layers "F.Cu" "F.Paste")
              (solder_paste_margin_ratio {ratio}) (solder_paste_margin {margin})
              (options (clearance outline) (anchor rect))
              (primitives (gr_line (start 0 0) (end 1 0.22) (width 0.35))))"#
            )
        };
        // Independent KiCad plots support a radial offset followed by the signed per-axis
        // anchor addition for erosion. These cases vary the wider side and the margin signs.
        for (size, ratio, margin, dx, anchor_height) in [
            ("0.8 0.3", -0.1, 0., -80_000, Some(240_000)),
            ("0.8 0.3", -0.1, 0.05, -30_000, Some(340_000)),
            ("0.3 0.8", 0.1, -0.04, -10_000, Some(880_000)),
            ("0.3 0.8", -0.1, 0., -30_000, None),
            ("0.8 0.3", 0.1, 0., 80_000, None),
        ] {
            let source = fixture(20260206, "", "", &pad(size, ratio, margin)).unwrap();
            let archive = encode_packed(source.project).unwrap();
            let project = decode_packed(&archive).unwrap().project;
            let footprint = project.boards().next().unwrap().footprints().next().unwrap();
            let land = footprint.pads[0].aperture_override(Side::Front, true).flatten().unwrap();
            let PadShape::Compound { offset_nm, paste_anchor_height_nm, .. } = land.shape else {
                panic!("expected analytic paste opening");
            };
            assert_eq!(offset_nm, dx);
            assert_eq!(paste_anchor_height_nm, anchor_height);
            let baseline = fixture(20260206, "", "", &pad(size, 0., dx as f64 / 1_000_000.)).unwrap().project;
            let output = |project: &crate::Project, model| {
                project
                    .boards()
                    .next()
                    .unwrap()
                    .fabrication_outputs()
                    .unwrap_or_else(|error| panic!("{size}, ratio {ratio}, margin {margin}, {model}: {error}"))
            };
            let actual = output(&project, "relative");
            let reference = output(&baseline, "uniform");
            assert_eq!(artwork(&actual, "-Top.gbr"), artwork(&reference, "-Top.gbr"));
            if let Some(height) = anchor_height {
                let x = if size == "0.8 0.3" { -250_000 } else { -100_000 };
                let at = Point { x_nm: land.center.x_nm + x, y_nm: land.center.y_nm + height / 2 - 1_000 };
                let original = baseline.boards().next().unwrap().footprints().next().unwrap();
                let eroded = original.pads[0].aperture_override(Side::Front, true).flatten().unwrap();
                assert!(land.contains_point(at));
                assert!(!eroded.contains_point(at));
                assert_ne!(artwork(&actual, "-Paste_Top.gbr"), artwork(&reference, "-Paste_Top.gbr"));
            } else {
                assert_eq!(artwork(&actual, "-Paste_Top.gbr"), artwork(&reference, "-Paste_Top.gbr"));
            }
        }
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

    #[test]
    fn native_mask_and_paste_override_inheritance_survives_reopen_and_flip() {
        use crate::board::{definition::USER_ARTWORK_FORMAT, pad_process::Process, setup::Side};
        use std::sync::Arc;

        let mut project = fixture(20260206, "", "", CIRCLE).unwrap().project;
        let board = Arc::make_mut(&mut Arc::make_mut(&mut project).board);
        let definition = Arc::make_mut(board.definitions.values_mut().next().unwrap());
        definition.format = USER_ARTWORK_FORMAT.into();
        definition.process = Some(Process { mask_margin_nm: Some(200_000), paste_ratio_ppm: Some(-100_000), ..Process::default() });
        definition.pads[0].process = Some(Process { paste_margin_nm: Some(-50_000), ..Process::default() });
        let bytes = encode_packed(project).unwrap();
        let project = decode_packed(&bytes).unwrap().project;
        let outputs = files(&project);
        assert!(artwork(&outputs, "-Mask_Top.gbr").contains("%ADD10C,1.400000*%"));
        assert!(artwork(&outputs, "-Paste_Top.gbr").contains("%ADD10C,0.700000*%"));
        let mut session = crate::Session::default();
        session.open_snapshot(project);
        let footprint = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        let id = footprint.id.clone();
        assert_eq!(footprint.pads[0].aperture_override(Side::Front, false).flatten().unwrap().size_nm, (1_400_000, 1_400_000));
        session
            .apply(
                crate::SET_FOOTPRINT_TRANSFORM,
                &serde_json::json!({
                    "footprint": id, "x_nm": 5_000_000, "y_nm": 5_000_000, "rotation": 90, "side": "back",
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let placed = session.project().unwrap().boards().next().unwrap().footprints().next().unwrap();
        assert_eq!(placed.pads[0].aperture_override(Side::Back, true).flatten().unwrap().size_nm, (700_000, 700_000));
        assert!(placed.pads[0].aperture_override(Side::Front, true).is_none());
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
