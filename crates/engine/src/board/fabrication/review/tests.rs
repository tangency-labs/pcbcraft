use super::{
    super::{Archive, Output},
    Finding, LayerRole, Mark, Package, point,
};

/// Build a real ZIP with staged file bytes and the exporter manifest.
fn package(files: &[(&str, &str)]) -> Archive {
    Archive::new(&files.iter().map(|(name, contents)| Output { name: (*name).into(), contents: (*contents).into() }).collect::<Vec<_>>()).unwrap()
}

fn gerber(function: &str, commands: &str) -> String {
    format!(
        "%TF.SameCoordinates,Original*%\n%TF.FileFunction,{function}*%\n%TF.FilePolarity,Positive*%\n%FSLAX46Y46*%\n%MOMM*%\n%LPD*%\nG01*\n{commands}M02*\n"
    )
}

/// The export writes one anchored flash, and fabrication review reads its core and round expansion.
#[test]
fn polygon_pad_flashes_round_trip_through_fabrication_review() {
    use super::super::{ApertureFunction, Frame, Gerber};
    use crate::board::{definition::PadShape, view::PadLand};

    let center = point(10_000_000, 5_000_000);
    let (x, y) = (center.x_nm, center.y_nm);
    let vertices = [point(x - 400_000, y - 200_000), point(x + 800_000, y - 200_000), point(x - 400_000, y + 500_000)];
    let corners = [vertices[0], vertices[1], point(x + 800_000, y + 500_000), vertices[2]];
    for stroke_nm in [0, 90_000] {
        let mut writer = Gerber::new(Frame::BOARD_ZERO);
        writer
            .pad(
                PadLand {
                    center,
                    corners,
                    size_nm: (1_200_000, 700_000),
                    shape: PadShape::Polygon { points: vertices.into(), stroke_nm },
                    analytic: None,
                    corner_radius_nm: 0,
                    cardinal: true,
                },
                true,
                ApertureFunction::SmdPad,
            )
            .unwrap();
        let copper = writer.finish("Copper,L1,Top", "Positive", "Original", "");
        assert_eq!(copper.matches("D03*").count(), 1);
        assert!(copper.contains("X10000000Y-5000000D03*"));
        assert!(!copper.contains("G36*"));
        let archive = package(&[("copper.gbr", &copper)]);
        let review = Package::read(archive.bytes()).unwrap();
        let marks = &review.layers[0].marks;
        assert_eq!(marks.len(), if stroke_nm == 0 { 1 } else { 7 });
        assert!(matches!(&marks[0], Mark::Polygon(points) if **points == vertices.map(|p| point(p.x_nm, -p.y_nm))));
        if stroke_nm != 0 {
            assert!(matches!(marks[1], Mark::Strip { width_nm: 90_000, .. }));
            assert!(matches!(marks[2], Mark::Stroke { diameter_nm: 90_000, .. }));
        }
    }
}

/// The stroked macro can omit an unsafe core only when the stroke covers the same copper.
#[test]
fn thin_polygon_pad_uses_stroke_only_or_refuses_export() {
    use super::super::{ApertureFunction, Frame, Gerber};
    use crate::board::{definition::PadShape, view::PadLand};

    let corners = [point(-500_000, -250), point(500_000, -250), point(500_000, 250), point(-500_000, 250)];
    let land = |stroke_nm| PadLand {
        center: point(0, 0),
        corners,
        size_nm: (1_000_000, 500),
        shape: PadShape::Polygon { points: corners.into(), stroke_nm },
        analytic: None,
        corner_radius_nm: 0,
        cardinal: true,
    };
    let mut writer = Gerber::new(Frame::BOARD_ZERO);
    for stroke in [0, 1_500] {
        let error = writer.pad(land(stroke), true, ApertureFunction::SmdPad).unwrap_err();
        assert!(error.contains("too narrow for Gerber"), "{error}");
    }
    writer.pad(land(90_000), true, ApertureFunction::SmdPad).unwrap();
    let copper = writer.finish("Copper,L1,Top", "Positive", "Original", "");
    assert_eq!(copper.matches("D03*").count(), 1);
    assert!(!copper.lines().any(|line| line.starts_with("4,1,")));
    let review = Package::read(package(&[("copper.gbr", &copper)]).bytes()).unwrap();
    let marks = &review.layers[0].marks;
    assert_eq!(marks.len(), 8);
    assert!(marks.iter().all(|mark| matches!(mark, Mark::Strip { width_nm: 90_000, .. } | Mark::Stroke { diameter_nm: 90_000, .. })));
}

#[test]
fn fabrication_review_reads_round_hits_and_finds_open_profile() {
    let outline = gerber("Profile,NP", "%ADD10C,0.100000*%\nD10*\nX0Y0D02*\nX2000000Y0D01*\n");
    let zip =
        package(&[("outline.gbr", &outline), ("plated.drl", "M48\n; TYPE=PLATED\nFMAT,2\nMETRIC\nT1C0.300\n%\nG90\nG05\nT1\nX1.250Y-0.500\nM30\n")]);
    let review = Package::read(zip.bytes()).unwrap();
    let drill = &review.layers[1];
    assert_eq!(drill.role, LayerRole::PlatedDrill);
    assert_eq!(drill.tools[0].hits, 1);
    assert!(matches!(drill.marks[0], Mark::Stroke { ends, diameter_nm: 300_000 } if ends == [point(1_250_000, -500_000); 2]));
    assert!(review.findings.contains(&Finding::OpenOutline { endpoints: 2, first: point(0, 0) }));
}

/// X3 component files take assembly roles, and a full-circle outline becomes display chords
/// on its authored circle.
#[test]
fn fabrication_review_reads_assembly_layers_and_circle_outlines() {
    let outline = "%ADD10C,0.100000*%\nD10*\nX1000000Y0D02*\nG75*\nG03*\nX1000000Y0I-1000000J0D01*\nG01*\n";
    let top = gerber("Component,L1,Top", &format!("{outline}%ADD11P,0.360000X4X0.0*%\nD11*\n%TO.P,R1,1*%\nX0Y0D03*\n"));
    let zip = package(&[("kit-Assembly_Top.gbr", &top), ("kit-Assembly_Bottom.gbr", &gerber("Component,L4,Bot", ""))]);
    let review = Package::read(zip.bytes()).unwrap();
    let roles: Vec<_> = review.layers.iter().map(|layer| serde_json::to_value(layer.role).unwrap().as_str().unwrap().to_owned()).collect();
    assert_eq!(roles, ["top_assembly", "bottom_assembly"]);
    assert_eq!(review.layers[0].role.label(), "Top assembly");
    assert_eq!(review.layers[1].role.label(), "Bottom assembly");
    assert!(!review.layers[0].role.is_drill());
    let Some((diamond, chords)) = review.layers[0].marks.split_last() else { panic!("Expected the pin flash and outline") };
    assert!(matches!(diamond, Mark::Polygon(_)));
    assert!(chords.len() > 20);
    for (index, mark) in chords.iter().enumerate() {
        let Mark::Stroke { ends, diameter_nm } = mark else { panic!("Expected a chord") };
        assert_eq!(*diameter_nm, 100_000);
        if index > 0 {
            let Mark::Stroke { ends: previous, .. } = &chords[index - 1] else { panic!("Expected a chord") };
            assert_eq!(previous[1], ends[0]);
        }
        for end in ends {
            assert!(((end.x_nm as f64).hypot(end.y_nm as f64) - 1_000_000.).abs() < 2_000., "{end:?}");
        }
    }
}

/// Each copper plot keeps its X2 layer number, so both inner layers of a four-layer board keep
/// their stackup position; other plots have none.
#[test]
fn fabrication_review_keeps_copper_layer_numbers() {
    let zip = package(&[
        ("kit-In1_Cu.gbr", &gerber("Copper,L2,Inr", "")),
        ("kit-In2_Cu.gbr", &gerber("Copper,L3,Inr", "")),
        ("kit-Assembly_Top.gbr", &gerber("Component,L1,Top", "")),
    ]);
    let review = Package::read(zip.bytes()).unwrap();
    let numbers: Vec<_> = review.layers.iter().map(|layer| (layer.role, layer.copper)).collect();
    assert_eq!(numbers, [(LayerRole::InnerCopper, Some(2)), (LayerRole::InnerCopper, Some(3)), (LayerRole::TopAssembly, None)]);
}

/// Arcs outside a pour need the writer's multi-quadrant mode, one circle and a return to
/// linear plotting; an unknown component function is still refused.
#[test]
fn fabrication_review_refuses_unregistered_or_unfinished_arcs() {
    let start = "%ADD10C,0.100000*%\nD10*\nX1000000Y0D02*\n";
    for (commands, error) in [
        (format!("{start}G03*\nX1000000Y0I-1000000J0D01*\nG01*\n"), "Unsupported Gerber record"),
        (format!("{start}G75*\nG03*\nX2000000Y0I-1000000J0D01*\nG01*\n"), "Gerber arc radius differs at its ends"),
        (format!("{start}G75*\nG03*\nX1000000Y0I0J0D01*\nG01*\n"), "Gerber arc without radius"),
        (format!("{start}G75*\nG03*\nX1000000Y0I-1000000J0D01*\n"), "Incomplete or unsupported"),
        (format!("{start}G75*\nG03*\nX1000000Y0I-1000000J0D03*\nG01*\n"), "Unsupported Gerber draw operation"),
        // Outside an arc, an I/J offset on a flash or a move is not something the writer emits.
        (format!("{start}X0Y0I5J0D03*\n"), "Unsupported Gerber draw operation"),
        (format!("{start}X0Y0I5J0D02*\n"), "Unsupported Gerber draw operation"),
    ] {
        let zip = package(&[("kit-Assembly_Top.gbr", &gerber("Component,L1,Top", &commands))]);
        assert!(Package::read(zip.bytes()).unwrap_err().contains(error), "{commands}");
    }
    let zip = package(&[("kit.gbr", &gerber("Component,L1,Bot", ""))]);
    assert!(Package::read(zip.bytes()).unwrap_err().contains("Unsupported X2 file function"));
}

/// New exports correlate plot and drill frames even when the ZIP manifest validates each file.
#[test]
fn fabrication_review_requires_a_shared_export_frame() {
    let frame = "e39a1667-32ab-87fd-b5db-a97c013e3c58";
    let other = "f39a1667-32ab-87fd-b5db-a97c013e3c58";
    let outline = gerber("Profile,NP", "").replace("SameCoordinates,Original", &format!("SameCoordinates,{frame}"));
    let drill = |identity: &str| format!("M48\n; TYPE=PLATED\n; #@! TF.SameCoordinates,{identity}\nFMAT,2\nMETRIC\n%\nG90\nG05\nM30\n");
    let matching = package(&[("outline.gbr", &outline), ("plated.drl", &drill(frame))]);
    assert_eq!(Package::read(matching.bytes()).unwrap().layers.len(), 2);
    let mismatched = package(&[("outline.gbr", &outline), ("plated.drl", &drill(other))]);
    assert!(Package::read(mismatched.bytes()).unwrap_err().contains("fabrication layer coordinate frames differ"));
}

#[test]
fn fabrication_review_rejects_unverified_or_unsupported_geometry() {
    let outline = gerber("Profile,NP", "%LPC*%\n");
    let error = Package::read(package(&[("outline.gbr", &outline)]).bytes()).unwrap_err();
    assert!(error.contains("Unsupported Gerber record"), "{error}");

    let original = package(&[("outline.gbr", &outline)]);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(original.bytes())).unwrap();
    use std::io::{Read, Write};
    use zip::write::SimpleFileOptions;
    let mut manifest = Vec::new();
    zip.by_name("manifest.json").unwrap().read_to_end(&mut manifest).unwrap();
    let mut tampered = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    tampered.start_file("outline.gbr", SimpleFileOptions::default()).unwrap();
    tampered.write_all(outline.replace("LPC", "LPD").as_bytes()).unwrap();
    tampered.start_file("manifest.json", SimpleFileOptions::default()).unwrap();
    tampered.write_all(&manifest).unwrap();
    let bytes = tampered.finish().unwrap().into_inner();
    assert!(Package::read(&bytes).unwrap_err().contains("SHA-256 differs"));
}

/// Exercise both the ZIP library's collapsed exact duplicates and the review's case-folded check.
#[test]
fn fabrication_review_rejects_duplicate_members() {
    let outline = gerber("Profile,NP", "");
    let bytes = package(&[("outline.gbr", &outline), ("Outline.gbr", &outline)]);
    assert!(Package::read(bytes.bytes()).unwrap_err().contains("Invalid or duplicate fabrication member name"));

    // ZIP writers disallow exact duplicates. Rename the second file in both ZIP headers.
    let mut bytes = bytes.bytes().to_vec();
    let name = b"Outline.gbr";
    let offsets: Vec<_> = bytes.windows(name.len()).enumerate().filter_map(|(offset, window)| (window == name).then_some(offset)).collect();
    assert_eq!(offsets.len(), 2);
    for offset in offsets {
        bytes[offset] = b'o';
    }
    assert!(Package::read(&bytes).unwrap_err().contains("duplicate member names"));
}

/// An isolated stroke stays open even when the plot traverses it in both directions.
#[test]
fn fabrication_review_counts_retraced_outline_edges_once() {
    let closed = "%ADD10C,0.100000*%\nD10*\nX0Y0D02*\nX100Y0D01*\nX100Y100D01*\nX0Y100D01*\nX0Y0D01*\n";
    let outline = gerber("Profile,NP", closed);
    let review = Package::read(package(&[("outline.gbr", &outline)]).bytes()).unwrap();
    assert!(!review.findings.iter().any(|finding| matches!(finding, Finding::OpenOutline { .. })));
    let outline = gerber("Profile,NP", &format!("{closed}X200Y0D02*\nX300Y0D01*\nX200Y0D01*\n"));
    let review = Package::read(package(&[("outline.gbr", &outline)]).bytes()).unwrap();
    assert!(review.findings.contains(&Finding::OpenOutline { endpoints: 2, first: point(200, 0) }));
}

/// The first or last header line cannot override the other, and plating must be present.
#[test]
fn fabrication_review_requires_one_drill_plating_declaration() {
    for declarations in ["", "; TYPE=PLATED\n; TYPE=NON_PLATED\n", "; TYPE=NON_PLATED\n; TYPE=PLATED\n", "; TYPE=PLATED\n; TYPE=PLATED\n"] {
        let drill = format!("M48\n{declarations}FMAT,2\nMETRIC\n%\nG90\nG05\nM30\n");
        let error = Package::read(package(&[("drill.drl", &drill)]).bytes()).unwrap_err();
        assert!(error.contains("plating"), "{error}");
    }
}

/// Historic TYPE comments and modern XNC file functions must identify the same plating.
#[test]
fn fabrication_review_checks_xnc_drill_plating() {
    let drill =
        |legacy_type: &str, xnc: &str| format!("M48\n; TYPE={legacy_type}\n{xnc}FMAT,2\nMETRIC\nT1C0.300\n%\nG90\nG05\nT1\nX1.000Y2.000\nM30\n");
    let plated = "; #@! TF.FileFunction,Plated,1,2,PTH\n";
    let non_plated = "; #@! TF.FileFunction,NonPlated,1,2,NPTH\n";
    for (legacy_type, xnc, role) in [("PLATED", "", LayerRole::PlatedDrill), ("NON_PLATED", non_plated, LayerRole::NonPlatedDrill)] {
        let zip = package(&[("drill.drl", &drill(legacy_type, xnc))]);
        let review = Package::read(zip.bytes()).unwrap();
        assert_eq!(review.layers[0].role, role);
        assert_eq!(review.layers[0].tools[0].hits, 1);
    }
    for (legacy_type, xnc) in [("PLATED", non_plated), ("NON_PLATED", plated)] {
        let zip = package(&[("drill.drl", &drill(legacy_type, xnc))]);
        assert!(Package::read(zip.bytes()).unwrap_err().contains("disagrees with the TYPE plating declaration"));
    }
    let duplicate = drill("PLATED", &format!("{plated}{plated}"));
    assert!(Package::read(package(&[("drill.drl", &duplicate)]).bytes()).unwrap_err().contains("Duplicate XNC drill file function"));
}

/// A second file attribute cannot override the interpretation of the entire plot.
#[test]
fn fabrication_review_rejects_redeclared_gerber_file_attributes() {
    for polarity in ["Positive", "Negative"] {
        let plot = gerber("Copper,L1,Top", &format!("%TF.FilePolarity,{polarity}*%\n"));
        assert!(Package::read(package(&[("copper.gbr", &plot)]).bytes()).unwrap_err().contains("Duplicate Gerber file polarity"));
    }
    for role in ["Copper,L1,Top", "Copper,L2,Bot"] {
        let plot = gerber("Copper,L1,Top", &format!("%TF.FileFunction,{role}*%\n"));
        assert!(Package::read(package(&[("copper.gbr", &plot)]).bytes()).unwrap_err().contains("Duplicate Gerber file function"));
    }
}

/// A single circle is a valid dot aperture; an empty macro would silently lose that flash.
#[test]
fn fabrication_review_rejects_empty_rounded_pad_macros() {
    let flash = "%\n%ADD10RoundRect0*%\nD10*\nX0Y0D03*\n";
    let empty = gerber("Copper,L1,Top", &format!("%AMRoundRect0*\n{flash}"));
    assert!(Package::read(package(&[("top.gbr", &empty)]).bytes()).unwrap_err().contains("macro has no primitives"));
    let dot = gerber("Copper,L1,Top", &format!("%AMRoundRect0*\n1,1,0.3,0,0,0*\n{flash}"));
    let review = Package::read(package(&[("top.gbr", &dot)]).bytes()).unwrap();
    assert_eq!(review.layers[0].marks.len(), 1);
}

/// Zero signed area can mean a collapsed pad or a bow tie whose lobes cancel.
#[test]
fn fabrication_review_distinguishes_collapsed_pad_from_crossed_region() {
    let bow_tie = gerber("Copper,L1,Top", "G36*\nX0Y0D02*\nX100Y100D01*\nX0Y100D01*\nX100Y0D01*\nX0Y0D01*\nG37*\n");
    assert!(Package::read(package(&[("top.gbr", &bow_tie)]).bytes()).unwrap_err().contains("zero signed area"));
    let collapsed = gerber("Copper,L1,Top", "G36*\nX0Y0D02*\nX0Y50D01*\nX0Y100D01*\nX0Y0D01*\nG37*\n");
    let review = Package::read(package(&[("top.gbr", &collapsed)]).bytes()).unwrap();
    assert!(review.layers[0].marks.is_empty());
}

/// A crossing contour with nonzero area can otherwise pass ear clipping.
#[test]
fn fabrication_review_rejects_crossing_regions_with_nonzero_area() {
    let crossed = gerber("Copper,L1,Top", "G36*\nX0Y0D02*\nX8Y-2D01*\nX4Y0D01*\nX6Y-4D01*\nX4Y4D01*\nX0Y0D01*\nG37*\n");
    assert!(Package::read(package(&[("top.gbr", &crossed)]).bytes()).unwrap_err().contains("Gerber region has crossing edges"));
    let simple = gerber("Copper,L1,Top", "G36*\nX0Y0D02*\nX6Y-4D01*\nX8Y-2D01*\nX4Y0D01*\nX4Y4D01*\nX0Y0D01*\nG37*\n");
    let review = Package::read(package(&[("top.gbr", &simple)]).bytes()).unwrap();
    assert_eq!(review.layers[0].marks.len(), 3);
}

/// A copper pour region joins its circular hole by a cut-in, uses multi-quadrant arcs and may
/// hold several contours; the review draws its exact area within the arc flattening.
#[test]
fn fabrication_review_draws_pour_regions_with_cut_ins_and_arcs() {
    let pour = "G75*\n%TA.AperFunction,Conductor*%\nG36*\nX0Y0D02*\nX10000000Y0D01*\nX10000000Y5000000D01*\nX7000000Y5000000D01*\nG02*\n\
X5000000Y3000000I-2000000J0D01*\nX3000000Y5000000I0J2000000D01*\nX5000000Y7000000I2000000J0D01*\nX7000000Y5000000I0J-2000000D01*\nG01*\n\
X10000000Y5000000D01*\nX10000000Y10000000D01*\nX0Y10000000D01*\nX0Y0D01*\nX20000000Y0D02*\nX21000000Y0D01*\nX21000000Y1000000D01*\nX20000000Y1000000D01*\nX20000000Y0D01*\nG37*\n%TD.AperFunction*%\n";
    let review = Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", pour))]).bytes()).unwrap();
    let area: f64 = review.layers[0]
        .marks
        .iter()
        .map(|mark| match mark {
            Mark::Polygon(v) => {
                v.iter()
                    .zip(v.iter().cycle().skip(1))
                    .map(|(a, b)| (a.x_nm as f64) * (b.y_nm as f64) - (a.y_nm as f64) * (b.x_nm as f64))
                    .sum::<f64>()
                    / 2.
            }
            other => panic!("{other:?}"),
        })
        .sum();
    let exact = 101e12 - std::f64::consts::PI * 4e12;
    // Chords within 1 µm of the hole's circle add at most its perimeter times 1 µm of copper.
    let flattening = 2. * std::f64::consts::PI * 2e6 * 1e3;
    assert!(area > exact && area - exact < flattening, "{area} against {exact}");

    let open = pour.replace("X0Y0D01*\nX20000000Y0D02*", "X20000000Y0D02*");
    assert!(Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", &open))]).bytes()).unwrap_err().contains("Gerber region is open"));
}

/// Analytic pad material is written as a pad region whose rounded corners are multi-quadrant
/// arcs (§4.10.2 allows G02 and G03 in a region). The review draws its area within the arc
/// flattening and checks each arc as it checks a pour's: G75 must select multi-quadrant mode,
/// an arc needs its I/J centre, and its radius must agree at both ends.
#[test]
fn fabrication_review_draws_arcs_in_pad_regions() {
    let pad = "G75*\n%TA.AperFunction,SMDPad,CuDef*%\nG36*\nX0Y0D02*\nX3000000Y0D01*\nG03*\nX4000000Y1000000I0J1000000D01*\nG01*\n\
X4000000Y2000000D01*\nX0Y2000000D01*\nX0Y0D01*\nG37*\n%TD.AperFunction*%\n";
    let read = |commands: &str| Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", commands))]).bytes());
    let review = read(pad).unwrap();
    let area: f64 = review.layers[0]
        .marks
        .iter()
        .map(|mark| match mark {
            Mark::Polygon(v) => (v
                .iter()
                .zip(v.iter().cycle().skip(1))
                .map(|(a, b)| (a.x_nm as f64) * (b.y_nm as f64) - (a.y_nm as f64) * (b.x_nm as f64))
                .sum::<f64>()
                / 2.)
                .abs(),
            other => panic!("{other:?}"),
        })
        .sum();
    // A 3 mm by 2 mm rectangle, a 1 mm square and a quarter disc of 1 mm radius; its chords lie
    // within 1 µm of the arc, so they remove at most the arc's length times 1 µm.
    let exact = 7e12 + std::f64::consts::PI * 1e12 / 4.;
    let flattening = std::f64::consts::PI / 2. * 1e6 * 1e3;
    assert!(area <= exact && exact - area < flattening, "{area} against {exact}");

    assert!(read(&pad.replace("G75*\n", "")).unwrap_err().contains("Unsupported Gerber record"));
    assert!(read(&pad.replace("I0J1000000", "")).unwrap_err().contains("Unsupported Gerber region contour"));
    assert!(read(&pad.replace("I0J1000000", "I0J1500000")).unwrap_err().contains("Gerber arc radius differs at its ends"));
    assert!(read(&pad.replace("I0J1000000", "I0J0")).unwrap_err().contains("Gerber arc without radius"));
    let arc_first = pad.replace("X0Y0D02*\nX3000000Y0D01*\nG03*\n", "G03*\nX0Y0I0J1000000D02*\n");
    assert!(read(&arc_first).unwrap_err().contains("Unsupported Gerber region contour"));

    // A half disc closed while still in circular mode is refused as a pad exactly as it is as
    // a pour; restoring G01 before G37, as the writer does, reads in both.
    for function in ["SMDPad,CuDef", "Conductor"] {
        let half_disc = |restore: &str| {
            format!(
                "G75*\n%TA.AperFunction,{function}*%\nG36*\nX0Y0D02*\nX2000000Y0D01*\nG03*\nX0Y0I-1000000J0D01*\n{restore}G37*\nG01*\n%TD.AperFunction*%\n"
            )
        };
        assert!(read(&half_disc("")).unwrap_err().contains("Gerber region is open"), "{function}");
        assert!(read(&half_disc("G01*\n")).is_ok(), "{function}");
    }
}

/// Each arc of a pad region counts once against the written coordinates but flattens to up to
/// 1024 points. A contour that grows longer than the review budget could check for crossings is
/// refused while it is read, before the rest of its arcs are flattened and before the pair scan.
#[test]
fn fabrication_review_refuses_pad_regions_whose_arcs_outgrow_the_crossing_check() {
    // 64 full circles of 500 mm radius, 1024 chords each: 65 536 points, whose 65 536² pair
    // count wraps to 0 in a 32-bit `usize`.
    let mut region = String::from("G75*\n%TA.AperFunction,SMDPad,CuDef*%\nG36*\nX0Y0D02*\nG03*\n");
    for _ in 0..64 {
        region += "X0Y0I500000000J0D01*\n";
    }
    region += "G01*\nG37*\n%TD.AperFunction*%\n";
    let error = super::gerber::read(&gerber("Copper,L1,Top", &region), &mut super::MAX_MARKS.clone()).err();
    assert_eq!(error.as_deref(), Some("Unsupported Gerber region contour (X0Y0I500000000J0D01*)"));
}

/// The crossing check's charge never wraps: a contour whose pair count does not fit in `usize`
/// (65 536 points on a 32-bit target such as the browser build) costs more than any budget. The
/// region vertex limit is the longest contour the whole review budget can check.
#[test]
fn region_crossing_charge_does_not_wrap() {
    use super::gerber::{MAX_REGION_VERTICES, crossing_charge};
    assert_eq!(crossing_charge(65_535), 33_553_408);
    assert!(crossing_charge(65_536) >= 33_554_432);
    // The smallest count whose square overflows `usize` on this target.
    assert_eq!(crossing_charge(1 << (usize::BITS / 2)), usize::MAX);
    assert_eq!(crossing_charge(usize::MAX), usize::MAX);
    assert!(crossing_charge(MAX_REGION_VERTICES) <= super::MAX_MARKS);
    assert!(crossing_charge(MAX_REGION_VERTICES + 1) > super::MAX_MARKS);
}

/// A pour with many tall staggered holes, each joined to the bottom edge by a cut-in, keeps
/// every hole's edges active in most bands, so the sweep visits about the square of the hole
/// count. That work is charged to the mark budget as the sweep runs: a small budget stops it
/// although its trapezoids alone would fit, and the full review budget still reads the pour.
#[test]
fn fabrication_review_charges_pour_sweep_work_to_the_mark_budget() {
    let mut pour = String::from("%TA.AperFunction,Conductor*%\nG36*\nX0Y0D02*\n");
    for hole in 0..1600_i64 {
        let (x, y) = (1_000 + hole * 5_000, 1_000 + hole * 1_000);
        let (right, top) = (x + 2_000, y + 3_000_000);
        // Up the cut-in, around the hole clockwise, and back down the same cut-in.
        pour += &format!("X{x}Y0D01*\nX{x}Y{y}D01*\nX{x}Y{top}D01*\nX{right}Y{top}D01*\nX{right}Y{y}D01*\nX{x}Y{y}D01*\nX{x}Y0D01*\n");
    }
    pour += "X8100000Y0D01*\nX8100000Y5000000D01*\nX0Y5000000D01*\nX0Y0D01*\nG37*\n%TD.AperFunction*%\n";
    let text = gerber("Copper,L1,Top", &pour);
    let mut small = 20_000;
    assert_eq!(super::gerber::read(&text, &mut small).err().as_deref(), Some("Fabrication geometry exceeds the review limit (G37*)"));
    let mut full = super::MAX_MARKS;
    let (layer, _) = super::gerber::read(&text, &mut full).unwrap();
    assert!(layer.marks.len() < 20_000, "{} marks", layer.marks.len());
}

/// A pour arc whose centre is its start point (I0J0) has no circle, so the review refuses it
/// instead of drawing a line; a quarter arc and a full circle with a radius are still drawn.
#[test]
fn fabrication_review_refuses_pour_arcs_without_radius() {
    let read = |contour: &str| {
        let pour = format!("G75*\n%TA.AperFunction,Conductor*%\nG36*\n{contour}G37*\n%TD.AperFunction*%\n");
        Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", &pour))]).bytes())
    };
    let corner = |arc: &str| format!("X0Y0D02*\nX1000000Y0D01*\nG03*\n{arc}G01*\nX0Y0D01*\n");
    assert!(read(&corner("X0Y1000000I0J0D01*\n")).unwrap_err().contains("arc without radius"));
    assert!(read(&corner("X0Y1000000I-1000000J0D01*\n")).is_ok());
    assert!(read("X1000000Y0D02*\nG03*\nX1000000Y0I-1000000J0D01*\nG01*\n").is_ok());
}

/// The open pour's vertex count includes the chords that flattening appends for an arc: 4,000
/// full circles of 300 mm radius flatten to about 4.1 million points, over the review's limit.
#[test]
fn fabrication_review_counts_flattened_arc_points_toward_the_pour_limit() {
    let mut pour = String::from("G75*\n%TA.AperFunction,Conductor*%\nG36*\nX300000000Y0D02*\nG03*\n");
    pour += &"X300000000Y0I-300000000J0D01*\n".repeat(4_000);
    let error = super::gerber::read(&gerber("Copper,L1,Top", &pour), &mut super::MAX_MARKS.clone()).err();
    assert!(error.is_some_and(|error| error.contains("exceeds the review limit")), "the pour is refused");
}

/// Whether a point lies inside a polygon mark, by crossing number.
fn inside(polygon: &[super::Point], x: f64, y: f64) -> bool {
    let mut odd = false;
    for (a, b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
        if (ay > y) != (by > y) && x < ax + (bx - ax) * (y - ay) / (by - ay) {
            odd = !odd;
        }
    }
    odd
}

/// Each contour of a region statement is filled on its own and the region is their union
/// (§4.10.1): a clockwise 6 mm square inside a counter-clockwise 10 mm square adds nothing and
/// removes nothing, so the review draws copper inside it.
#[test]
fn fabrication_review_fills_each_pour_contour_on_its_own() {
    let pour = "%TA.AperFunction,Conductor*%\nG36*\nX0Y0D02*\nX10000000Y0D01*\nX10000000Y10000000D01*\nX0Y10000000D01*\nX0Y0D01*\n\
X2000000Y2000000D02*\nX2000000Y8000000D01*\nX8000000Y8000000D01*\nX8000000Y2000000D01*\nX2000000Y2000000D01*\nG37*\n%TD.AperFunction*%\n";
    let review = Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", pour))]).bytes()).unwrap();
    let marks = &review.layers[0].marks;
    let covered = |x: f64, y: f64| marks.iter().any(|mark| matches!(mark, Mark::Polygon(v) if inside(v, x, y)));
    assert!(covered(5e6, 5e6), "inside the inner square is copper");
    assert!(covered(1e6, 1e6) && !covered(11e6, 5e6));
}

/// An arc whose start and end lie at different distances from its centre is refused rather
/// than drawn as some other curve: on one ray it would sweep a full disk. A writer's rounding of
/// a few nanometres is still drawn.
#[test]
fn fabrication_review_refuses_pour_arcs_whose_radii_differ() {
    let read = |end: &str, center: &str| {
        let pour = format!(
            "G75*\n%TA.AperFunction,Conductor*%\nG36*\nX0Y0D02*\nX1000000Y0D01*\nG03*\n{end}{center}D01*\nG01*\nX0Y0D01*\nG37*\n%TD.AperFunction*%\n"
        );
        Package::read(package(&[("top.gbr", &gerber("Copper,L1,Top", &pour))]).bytes())
    };
    for end in ["X2000000Y0", "X2000000Y1"] {
        assert!(read(end, "I-1000000J0").unwrap_err().contains("radius"), "{end}");
    }
    assert!(read("X0Y1000003", "I-1000000J0").is_ok());
}

/// The artwork area of a layer whose polygon marks do not overlap.
fn polygon_area(marks: &[Mark]) -> f64 {
    marks
        .iter()
        .filter_map(|mark| match mark {
            Mark::Polygon(vertices) => Some(vertices),
            _ => None,
        })
        .map(|vertices| {
            let edges = vertices.iter().zip(vertices.iter().cycle().skip(1));
            edges.map(|(a, b)| a.x_nm as f64 * b.y_nm as f64 - a.y_nm as f64 * b.x_nm as f64).sum::<f64>().abs() / 2.
        })
        .sum()
}

/// A filled footprint circle is plotted as one sampled region, and the exported package reopens
/// in Manufacturing with that fill intact, on either board side and beside a filled rectangle.
#[test]
fn filled_footprint_circle_survives_export_and_reopen() {
    use crate::{Session, kicad_import};
    let schematic = r#"(kicad_sch (version 20231120)
      (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
        (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
      (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
    for (side, plot) in [("F", "-Silkscreen_Top.gbr"), ("B", "-Silkscreen_Bottom.gbr")] {
        let board = format!(
            r#"(kicad_pcb (version 20260206)
              (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
              (footprint "Test:Mark" (at 10 10) (layer "{side}.Cu") (property "Reference" "R1")
                (pad "1" smd circle (at 0 0) (size 1 1) (layers "{side}.Cu" "{side}.Mask"))
                (fp_circle (center 5 5) (end 6 5) (stroke (width 0) (type solid)) (fill solid) (layer "{side}.SilkS"))
                (fp_rect (start -5 -5) (end -4 -4) (stroke (width 0) (type solid)) (fill solid) (layer "{side}.SilkS"))))"#
        );
        let imported = kicad_import::board::import(kicad_import::import(schematic, "Filled circle").unwrap(), &board).unwrap();
        let mut session = Session::default();
        session.open_snapshot(imported.project);
        let outputs = session.project().unwrap().boards().next().unwrap().fabrication_outputs().unwrap();
        let silk = outputs.iter().find(|output| output.name.ends_with(plot)).unwrap();
        assert_eq!(silk.contents.matches("G36*").count(), 2, "one region per filled shape");

        let review = Package::read(Archive::new(&outputs).unwrap().bytes()).unwrap();
        let layer = review.layers.iter().find(|layer| layer.name == silk.name).unwrap();
        // The 1 mm radius circle loses less than 0.1 % of its area to its 96 sides.
        let expected = std::f64::consts::PI * 1e12 + 1e12;
        let area = polygon_area(&layer.marks);
        assert!((area - expected).abs() < 4e9, "{side}: {area} is not {expected}");
        let covered = |x: f64, y: f64| layer.marks.iter().any(|mark| matches!(mark, Mark::Polygon(v) if inside(v, x, y)));
        // Find the circle by its extent, so the check does not repeat the placement transform.
        let circle = |x: f64, y: f64| covered(x, y) && covered(x + 0.9e6, y + 1.) && covered(x - 0.9e6, y + 1.) && covered(x + 1., y + 0.9e6);
        let centres = [(15e6, -15e6), (15e6, -5e6), (5e6, -15e6), (5e6, -5e6)];
        assert_eq!(centres.iter().filter(|(x, y)| circle(x + 10., y + 10.)).count(), 1, "{side}: the circle is filled to its edge");
    }
}

/// Region contours up to the longest filled drawing are read with their whole interior; a longer
/// one is refused.
#[test]
fn fabrication_review_reads_long_region_contours_up_to_the_drawing_limit() {
    let circle = |sides: usize| {
        let at = |index: usize| {
            let angle = std::f64::consts::TAU * (index % sides) as f64 / sides as f64;
            format!("X{}Y{}", (1e8 * angle.cos()).round() as i64, (1e8 * angle.sin()).round() as i64)
        };
        let draws: String = (1..=sides).map(|index| format!("{}D01*\n", at(index))).collect();
        gerber("Legend,Top", &format!("%TA.AperFunction,Material*%\nG36*\n{}D02*\n{draws}G37*\n%TD.AperFunction*%\n", at(0)))
    };
    let limit = crate::board::drawing::MAX_FILLED_POINTS;
    for sides in [63, 64, 96, limit] {
        let review = Package::read(package(&[("silk.gbr", &circle(sides))]).bytes()).unwrap();
        let angle = std::f64::consts::TAU / sides as f64;
        let expected = sides as f64 / 2. * angle.sin() * 1e16;
        let area = polygon_area(&review.layers[0].marks);
        assert!((area / expected - 1.).abs() < 1e-6, "{sides} sides: {area} is not {expected}");
    }
    assert!(Package::read(package(&[("silk.gbr", &circle(limit + 1))]).bytes()).unwrap_err().contains("Unsupported Gerber region contour"));
}

/// A contour that crosses itself is refused at any length, with or without repeated points.
#[test]
fn fabrication_review_refuses_crossing_region_contours_of_any_length() {
    let region = |points: &[(i64, i64)]| {
        let draws: String = points[1..].iter().map(|(x, y)| format!("X{x}Y{y}D01*\n")).collect();
        let (x, y) = points[0];
        gerber("Legend,Top", &format!("%TA.AperFunction,Material*%\nG36*\nX{x}Y{y}D02*\n{draws}G37*\n%TD.AperFunction*%\n"))
    };
    let refused = |points: &[(i64, i64)]| Package::read(package(&[("silk.gbr", &region(points))]).bytes()).unwrap_err().contains("crossing edges");
    // An uneven bow tie, so its signed area is not zero.
    let mut padded = vec![(0, 0), (10_000_000, 10_000_000), (0, 10_000_000), (8_000_000, 0)];
    padded.resize(70, (0, 0));
    assert!(refused(&padded), "a short contour padded with repeated points");
    // The same bow tie with its first leg split into 100 edges.
    let mut long: Vec<_> = (0..=100).map(|step| (step * 100_000, step * 100_000)).collect();
    long.extend([(0, 10_000_000), (8_000_000, 0), (0, 0)]);
    assert!(refused(&long), "a long contour");
}
