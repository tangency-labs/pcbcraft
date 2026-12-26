//! Tests for the pure impedance calculation interface, explicit Dk selection and provenance.

mod edge_coupled;
mod routed;
mod stripline;

use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP,
    board::{
        materials::{
            Construction, DielectricReport, DielectricValueKind, Material, MeasurementAxis, PrepregPly, ReportBasis, Source as MaterialSource,
        },
        setup::{BoardSetup, Stratum, ThicknessBasis},
    },
};
use serde_json::json;
use std::{cell::RefCell, sync::Arc};

struct StackFixture {
    session: Session,
    board: Uuid,
    top: Uuid,
    bottom: Uuid,
    gap: Uuid,
}

/// Build a 2-layer board with initialized stackup through shared engine commands.
fn base_stack_fixture() -> StackFixture {
    let session = initialized_stack(2);
    let project = session.project().unwrap();
    let board = project.board_target().unwrap().board;
    let setup = project.board_setup().unwrap();
    let top = match &setup.stackup().strata[0] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected front copper stratum"),
    };
    let gap = match &setup.stackup().strata[1] {
        Stratum::Dielectric { id, .. } => *id,
        _ => panic!("expected dielectric stratum"),
    };
    let bottom = match &setup.stackup().strata[2] {
        Stratum::Copper { layer, .. } => *layer,
        _ => panic!("expected back copper stratum"),
    };
    StackFixture { session, board, top, bottom, gap }
}

/// Create an in-memory stack using the same commands as the editor.
fn initialized_stack(copper_layers: u64) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Impedance fixture","create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":copper_layers,"expected_revision":session.revision()})).unwrap();
    session
}

/// Apply a modified setup through shared `pcb.set_board_setup` with revision check.
fn apply_setup(session: &mut Session, setup_json: Value) {
    let setup: BoardSetup = serde_json::from_value(setup_json).unwrap();
    session.apply(SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();
}

/// Build a pinned material JSON object with caller-supplied dielectric reports.
fn material_with_reports(name: &str, reports: Vec<DielectricReport>) -> Material {
    let mut material = Material::new(name.to_owned()).unwrap();
    material.dielectric = reports;
    material
}

/// Build a sourced dielectric report fixture entry.
fn dielectric_report(dk: Option<u32>, df: Option<u32>, frequency_hz: Option<u64>) -> DielectricReport {
    DielectricReport {
        dk_millionths: dk,
        df_millionths: df,
        frequency_hz,
        method: Some("IPC-TM-650 2.5.5.9".to_owned()),
        value_kind: Some(DielectricValueKind::Test),
        basis: ReportBasis::Typical,
        source: MaterialSource {
            document: "Synthetic Laminate Datasheet".to_owned(),
            revision: Some("Rev A".to_owned()),
            locator: Some("Table 1".to_owned()),
        },
        temperature_milli_c: Some(23_000),
        axis: Some(MeasurementAxis::Z),
        glass_construction: Some("2116".to_owned()),
        resin_content_ppm: Some(540_000),
        specimen_thickness_nm: Some(120_000),
    }
}

/// Done test: calling with missing Dk (either no dielectric report or a Df-only report)
/// returns unresolved status with no numeric impedance and leaves project and undo unchanged.
#[test]
fn missing_dk_returns_unresolved_with_no_number() {
    let mut fixture = base_stack_fixture();
    let material_no_reports = material_with_reports("FR4-NoDk", Vec::new());
    let mat_ref = material_no_reports.reference();
    let mut setup_json = serde_json::to_value(fixture.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([material_no_reports]);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][0]["thickness_basis"] = json!(ThicknessBasis::Nominal);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(200_000);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    apply_setup(&mut fixture.session, setup_json.clone());

    let before_inspect = fixture.session.inspect();
    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_revision = fixture.session.revision();
    let before_root = fixture.session.history_root_revision();

    let reply = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": fixture.board,
                "signal_layer": fixture.top,
                "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 300_000,
            }),
        )
        .unwrap();

    assert_eq!(fixture.session.inspect(), before_inspect);
    assert_eq!((fixture.session.revision(), fixture.session.history_root_revision()), (before_revision, before_root));
    assert!(Arc::ptr_eq(&before_snapshot, &fixture.session.snapshot().unwrap()));

    let imp = &reply["impedance"];
    assert_eq!(imp["version"], REPORT_VERSION);
    assert_eq!(imp["board"]["board"], json!(fixture.board));
    assert_eq!(imp["status"], "missing_input");
    assert_eq!(imp["unverified"], true);
    assert_eq!(imp["label"], UNVERIFIED_LABEL);
    assert!(imp.get("estimate").is_none());
    assert!(imp["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()));
    assert_eq!(imp["inputs"]["substrate_dk"]["dk_millionths"], Value::Null);
    assert_eq!(imp["inputs"]["substrate_dk"]["source"], "unknown");
    assert_eq!(imp["missing_inputs"][0]["kind"], "missing_dielectric_report");
    assert_eq!(imp["missing_inputs"][0]["stratum_id"], json!(fixture.gap));
    assert_eq!(imp["missing_inputs"][0]["material"], json!(mat_ref));

    // A Df-only report (no Dk) must also return missing_input with no estimate.
    let df_only = material_with_reports("FR4-DfOnly", vec![dielectric_report(None, Some(15_000), Some(1_000_000_000))]);
    let df_ref = df_only.reference();
    setup_json["materials"] = json!([df_only]);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(df_ref), glass_construction: None });
    apply_setup(&mut fixture.session, setup_json);

    let reply_df = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": fixture.board,
                "signal_layer": fixture.top,
                "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 300_000,
                "selector": {"frequency_hz": 1_000_000_000},
            }),
        )
        .unwrap();
    let imp_df = &reply_df["impedance"];
    assert_eq!(imp_df["status"], "missing_input");
    assert!(imp_df.get("estimate").is_none());
    assert_eq!(imp_df["missing_inputs"][0]["kind"], "missing_dk_value");
    assert_eq!(imp_df["missing_inputs"][0]["material"], json!(df_ref));

    let unselected = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "signal_layer": fixture.top, "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip", "mode": "forward", "width_nm": 300_000,
            }),
        )
        .unwrap();
    assert_eq!(unselected["impedance"]["missing_inputs"][0]["kind"], "missing_dk_value");
    assert!(unselected["impedance"].get("estimate").is_none());
}

/// Missing dielectric thickness, missing copper thickness and mixed-ply prepreg gaps with no
/// combining rule all return unresolved with named causes and no numeric output.
#[test]
fn missing_thickness_and_mixed_ply_return_unresolved_with_no_number() {
    let mut fixture = base_stack_fixture();
    let mat_a = material_with_reports("Prepreg-A", vec![dielectric_report(Some(4_200_000), Some(16_000), Some(1_000_000_000))]);
    let mat_b = material_with_reports("Prepreg-B", vec![dielectric_report(Some(3_600_000), Some(9_000), Some(1_000_000_000))]);
    let mut ply_a = PrepregPly::new().unwrap();
    ply_a.material = Some(mat_a.reference());
    let mut ply_b = PrepregPly::new().unwrap();
    ply_b.material = Some(mat_b.reference());

    let mut setup_json = serde_json::to_value(fixture.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat_a, mat_b]);
    // Leave both copper thickness and dielectric thickness omitted, and mix two ply materials.
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Prepreg { plies: vec![ply_a, ply_b] });
    apply_setup(&mut fixture.session, setup_json);

    let reply = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": fixture.board,
                "signal_layer": fixture.top,
                "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 250_000,
                "selector": {"frequency_hz": 1_000_000_000},
            }),
        )
        .unwrap();
    let imp = &reply["impedance"];
    assert_eq!(imp["status"], "missing_input");
    assert!(imp.get("estimate").is_none());
    assert_eq!(imp["inputs"]["copper_thickness_nm"], json!({"value": null, "source": "unknown"}));
    assert_eq!(imp["inputs"]["height_nm"], json!({"value": null, "source": "unknown"}));
    let kinds: Vec<&str> = imp["missing_inputs"].as_array().unwrap().iter().map(|entry| entry["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"missing_copper_thickness"), "{kinds:?}");
    assert!(kinds.contains(&"missing_dielectric_thickness"), "{kinds:?}");
    assert!(kinds.contains(&"mixed_ply_no_combining_rule"), "{kinds:?}");
}

/// Multiple Dk reports on one material require an explicit selector; selecting one frequency
/// resolves provenance completely and passes through to the solver interface.
#[test]
fn ambiguous_dk_reports_require_explicit_selector_and_explicit_match_populates_provenance() {
    let mut fixture = base_stack_fixture();
    let mat = material_with_reports(
        "FR4-MultiFreq",
        vec![
            dielectric_report(Some(4_200_000), Some(18_000), Some(1_000_000_000)),
            dielectric_report(Some(4_050_000), Some(20_000), Some(10_000_000_000)),
        ],
    );
    let mat_ref = mat.reference();
    let mut setup_json = serde_json::to_value(fixture.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat]);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(180_000);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    setup_json["stackup"]["front_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_800_000});
    apply_setup(&mut fixture.session, setup_json);

    // Without a frequency selector, two reports match -> ambiguous unresolved with no number.
    let ambiguous = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": fixture.board,
                "signal_layer": fixture.top,
                "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 300_000,
            }),
        )
        .unwrap();
    assert_eq!(ambiguous["impedance"]["status"], "missing_input");
    assert_eq!(ambiguous["impedance"]["missing_inputs"][0]["kind"], "ambiguous_dielectric_report");
    assert!(ambiguous["impedance"].get("estimate").is_none());

    // Selecting 10 GHz uniquely resolves Dk 4.05 and populates full provenance; base interface
    // returns unsupported (no closed-form model registered yet) with no guessed number.
    let resolved = fixture
        .session
        .execute(
            CALCULATE_IMPEDANCE,
            &json!({
                "board": fixture.board,
                "signal_layer": fixture.top,
                "reference_layers": [fixture.bottom],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 300_000,
                "selector": {"frequency_hz": 10_000_000_000u64},
            }),
        )
        .unwrap();
    let imp = &resolved["impedance"];
    assert_eq!(imp["status"], "unsupported");
    assert_eq!(imp["unverified"], true);
    assert_eq!(imp["label"], UNVERIFIED_LABEL);
    assert!(imp.get("estimate").is_none());
    assert!(imp["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()));
    assert_eq!(imp["inputs"]["substrate_dk"]["dk_millionths"], 4_050_000);
    assert_eq!(imp["inputs"]["substrate_dk"]["source"], "stackup");
    assert_eq!(imp["inputs"]["copper_thickness_nm"]["value"], 35_000);
    assert_eq!(imp["inputs"]["height_nm"]["value"], 180_000);
    assert_eq!(imp["inputs"]["cover"]["source"], "stackup_mask");
    assert_eq!(imp["inputs"]["cover"]["rule"], MASK_RULE);
    assert_eq!(imp["inputs"]["cover"]["thickness_nm"], 20_000);
    assert_eq!(imp["inputs"]["cover"]["dk_millionths"], 3_800_000);
    assert_eq!(imp["inputs"]["dielectric_gaps"][0]["frequency_hz"], 10_000_000_000u64);
    assert_eq!(imp["inputs"]["dielectric_gaps"][0]["material_refs"], json!([mat_ref]));
    assert_eq!(imp["section_source"], "board_stackup");
    assert_eq!(
        imp["cross_section"]["cover"],
        json!({"coated": {"height_nm": 20_000, "height_source": "stackup_mask", "dk_millionths": 3_800_000, "dk_source": "stackup_mask"}})
    );
    assert_eq!(imp["method"]["cover_rule"], LAMINATE_TO_COVER_RULE);
}

/// The stub method block: every topology, a synthetic range, error limit and accuracy statement.
fn stub_method() -> MethodBlock {
    MethodBlock {
        name: "stub-microstrip (test only)".to_owned(),
        topology: None,
        formula: Some("synthetic constant stub".to_owned()),
        sources: vec!["unit test fixture".to_owned()],
        scope: Some(json!({"width_to_height": [0.5, 5.0]})),
        sampled_deviation: None,
        assumptions: vec!["synthetic constant result".to_owned()],
        error_limits: Some(ErrorLimits { max_relative_error_ppm: 50_000, reference: "unit test fixture".to_owned() }),
        supported_structures: Topology::ALL.to_vec(),
        validity: ValidityRange { description: "0.5 <= w/h <= 5.0".to_owned(), checked: true, in_range: None },
        accuracy: Some(AccuracyClaim {
            statement: "synthetic test stub only".to_owned(),
            source: "unit test fixture".to_owned(),
            page: Some("n/a".to_owned()),
        }),
        cover_rule: String::new(),
        not_checked: Vec::new(),
    }
}

/// Synthetic solver for tests: returns 50 ohms inside 0.5 <= w/h <= 5.0 and `unsupported` outside.
struct StubRangeSolver;

impl ImpedanceSolver for StubRangeSolver {
    fn method(&self) -> MethodBlock {
        stub_method()
    }

    /// Return 50 Ω only for a trial width and first reference span height with `0.5 <= w/h <= 5.0`.
    /// A missing width or height is `Unsupported`, so inverse-width trials without a width test
    /// dispatch, not a numeric result.
    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput {
        let width = trial.width_nm.unwrap_or(0);
        let height = section.reference_spans.first().map_or(0, |span| span.dielectric_thickness_nm);
        if !(height > 0 && width * 2 >= height && width <= height * 5) {
            return SolverOutput {
                status: Some(CalculationStatus::Unsupported),
                in_range: Some(false),
                unsupported_reason: Some("w/h outside model validity range 0.5..=5.0".to_owned()),
                ..SolverOutput::default()
            };
        }
        SolverOutput {
            status: Some(CalculationStatus::Estimated),
            in_range: Some(true),
            z0_ohms: Some(50.0),
            width_nm: trial.width_nm,
            ..SolverOutput::default()
        }
    }
}

/// Pluggable solver implementations receive the resolved cross-section, carry full provenance,
/// the method block and disclaimers on `estimated`, and return `unsupported` with no estimate when
/// out of range. The returned cross-section is reused with only the width changed.
#[test]
fn pluggable_solver_interface_supports_calculated_and_out_of_range_unsupported() {
    let mut fixture = base_stack_fixture();
    let mat = material_with_reports("FR4-Single", vec![dielectric_report(Some(4_200_000), Some(15_000), Some(1_000_000_000))]);
    let mat_ref = mat.reference();
    let mut setup_json = serde_json::to_value(fixture.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat]);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(200_000);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
    setup_json["stackup"]["front_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_800_000});
    apply_setup(&mut fixture.session, setup_json);

    let setup = fixture.session.project().unwrap().board_setup();
    let in_range_req = ImpedanceRequest {
        signal_layer: fixture.top,
        reference_layers: vec![fixture.bottom],
        topology: Topology::SurfaceMicrostrip,
        mode: CalculationMode::Forward,
        width_nm: Some(300_000),
        gap_nm: None,
        target_z0_milliohm: None,
        target_zdiff_milliohm: None,
        selector: DielectricSelector { frequency_hz: Some(1_000_000_000), ..Default::default() },
        model: Some("caller preference".to_owned()),
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    };
    let ok = calculate_impedance(setup, &in_range_req, &StubRangeSolver).unwrap();
    assert_eq!(ok.status, CalculationStatus::Estimated);
    assert!(ok.reasons.is_empty());
    assert_eq!(ok.version, REPORT_VERSION);
    assert_eq!(ok.method.name, "stub-microstrip (test only)");
    assert_eq!(ok.method.supported_structures, Topology::ALL.to_vec());
    assert_eq!(ok.method.cover_rule, LAMINATE_TO_COVER_RULE);
    assert_eq!(ok.requested_model.as_deref(), Some("caller preference"));
    assert!(ok.unverified);
    assert_eq!(ok.label, UNVERIFIED_LABEL);
    assert_eq!(ok.estimate.as_ref().and_then(|est| est.z0_ohms), Some(50.0));
    assert_eq!(ok.method.validity.in_range, Some(true));
    assert_eq!(ok.inputs.substrate_dk.dk_millionths, Some(4_200_000));
    assert_eq!(ok.inputs.substrate_dk.source, "stackup");
    assert_eq!(ok.section_source, SectionSource::BoardStackup);
    assert_eq!(ok.trial, in_range_req.trial());
    let (lower, upper) = ok.method.error_limits.as_ref().unwrap().interval(50.0).unwrap().endpoints();
    assert!((lower - 50.0 / 1.05).abs() < 1e-9 && (upper - 50.0 / 0.95).abs() < 1e-9, "{lower} {upper}");

    let out_of_range_req = ImpedanceRequest { width_nm: Some(2_000_000), ..in_range_req.clone() };
    let unsupported = calculate_impedance(setup, &out_of_range_req, &StubRangeSolver).unwrap();
    assert_eq!(unsupported.status, CalculationStatus::Unsupported);
    assert!(unsupported.estimate.is_none());
    assert_eq!(unsupported.method.validity.in_range, Some(false));
    assert!(!unsupported.reasons.is_empty());

    // Confirm once, then vary one input: the returned cross-section with only the width changed
    // gives the same answer as resolving the stackup again, and still reports `inputs`.
    let section = ok.cross_section.clone().unwrap();
    let varied = calculate_cross_section(&section, &out_of_range_req.trial(), &StubRangeSolver).unwrap();
    assert_eq!(varied.status, CalculationStatus::Unsupported);
    assert_eq!(varied.cross_section.as_ref(), Some(&section));
    assert_eq!(varied.section_source, SectionSource::Request);
    assert_eq!(varied.inputs.copper_thickness_nm.source, "request");
    assert_eq!(varied.inputs.substrate_dk.source, "request");
    assert_eq!(varied.inputs.cover.as_ref().map(|c| c.source.as_str()), Some("stackup_mask"));
    let again = calculate_cross_section(&section, &in_range_req.trial(), &StubRangeSolver).unwrap();
    assert_eq!((again.status, &again.estimate), (ok.status, &ok.estimate));
}

/// Record exactly what the numerically capable stub sees, including any unexpected dispatch.
#[derive(Default)]
struct RecordingSolver(RefCell<Vec<Vec<CrossSectionSpan>>>);

impl ImpedanceSolver for RecordingSolver {
    fn method(&self) -> MethodBlock {
        stub_method()
    }

    fn solve(&self, section: &CrossSection, trial: &Trial) -> SolverOutput {
        self.0.borrow_mut().push(section.reference_spans.clone());
        StubRangeSolver.solve(section, trial)
    }
}

/// Give each gap a different finished height and one pinned synthetic Dk report, and record a
/// front (20 um, Dk 3.8) and back (25 um, Dk 3.5) solder mask.
fn complete_stack(copper_layers: u64) -> Session {
    stack_with_masks(copper_layers, true)
}

/// [`complete_stack`], with or without the recorded solder masks.
fn stack_with_masks(copper_layers: u64, masks: bool) -> Session {
    let mut session = initialized_stack(copper_layers);
    let material = material_with_reports("Synthetic laminate", vec![dielectric_report(Some(4_200_000), None, Some(1_000_000_000))]);
    let reference = material.reference();
    let mut setup = serde_json::to_value(session.project().unwrap().board_setup().unwrap()).unwrap();
    setup["materials"] = json!([material]);
    for (index, stratum) in setup["stackup"]["strata"].as_array_mut().unwrap().iter_mut().enumerate() {
        if stratum["kind"] == "copper" {
            stratum["thickness_nm"] = json!(35_000);
        } else {
            stratum["thickness_nm"] = json!(120_000 + index / 2 * 80_000);
            stratum["construction"] = json!(Construction::Core { material: Some(reference), glass_construction: None });
        }
    }
    if masks {
        setup["stackup"]["front_solder_mask"] = json!({"thickness_nm": 20_000, "dk_millionths": 3_800_000});
        setup["stackup"]["back_solder_mask"] = json!({"thickness_nm": 25_000, "dk_millionths": 3_500_000});
    }
    apply_setup(&mut session, setup);
    session
}

/// Read copper layer IDs in physical order from the initialized stack.
fn copper_layers(setup: &BoardSetup) -> Vec<Uuid> {
    setup
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| match stratum {
            Stratum::Copper { layer, .. } => Some(*layer),
            _ => None,
        })
        .collect()
}

/// Build a complete forward request, varying only geometry or selector in each test.
fn forward_request(signal_layer: Uuid, reference_layers: Vec<Uuid>, topology: Topology) -> ImpedanceRequest {
    ImpedanceRequest {
        signal_layer,
        reference_layers,
        topology,
        mode: CalculationMode::Forward,
        width_nm: Some(300_000),
        gap_nm: topology.is_differential().then_some(150_000),
        target_z0_milliohm: None,
        target_zdiff_milliohm: None,
        selector: DielectricSelector { report_index: Some(0), ..Default::default() },
        model: None,
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    }
}

/// A caller name never claims model provenance, with or without resolved solver inputs.
#[test]
fn requested_model_is_separate_on_unresolved_and_unsupported_results() {
    let mut session = complete_stack(2);
    let layers = copper_layers(session.project().unwrap().board_setup().unwrap());
    let mut request = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    request.model = Some("Hammerstad-Jensen 1980".to_owned());
    let mut params = serde_json::to_value(request).unwrap();
    for (selector, status) in [(json!({"frequency_hz": 1}), "missing_input"), (json!({"report_index": 0}), "unsupported")] {
        params["selector"] = selector;
        let reply = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
        let result = &reply["impedance"];
        assert_eq!(result["status"], status);
        assert_eq!(result["method"]["name"], UNREGISTERED_METHOD);
        assert_eq!(result["requested_model"], "Hammerstad-Jensen 1980");
        assert_eq!(result["method"]["validity"]["checked"], false);
        assert!(result["method"].get("accuracy").is_none(), "{status}: unexpected accuracy");
        assert!(result.get("estimate").is_none(), "{status}: unexpected estimate");
        assert!(result["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()), "{status}: expected reasons");
    }
    params.as_object_mut().unwrap().remove("model");
    let omitted = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert!(omitted["impedance"].get("requested_model").is_none());
}

/// Discovery parameter validation accepts the published boundaries and rejects values outside them.
#[test]
fn impedance_catalog_validates_topology_mode_reference_bounds_and_targets() {
    let command = crate::command(CALCULATE_IMPEDANCE).unwrap();
    let layers = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(4)];
    let params = json!({
        "signal_layer": layers[0], "reference_layers": [layers[1]],
        "topology": "surface_microstrip", "mode": "inverse_width", "target_z0_milliohm": 1,
    });
    assert!(crate::check_params(command, &params).is_ok());
    let mut stripline = params.clone();
    stripline["topology"] = json!("edge_coupled_stripline");
    stripline["mode"] = json!("inverse_gap");
    stripline["reference_layers"] = json!([layers[1], layers[2]]);
    stripline["width_nm"] = json!(1);
    stripline["gap_nm"] = json!(MAX_CENTER_NM);
    stripline["target_zdiff_milliohm"] = json!(1_000_000_000_u64);
    stripline["selector"] = json!({"report_index": u32::MAX});
    assert!(crate::check_params(command, &stripline).is_ok());
    let mut covered = params.clone();
    covered["cover_height_nm"] = json!(100_000_000);
    covered["cover_dk_millionths"] = json!(1_000_001);
    assert!(crate::check_params(command, &covered).is_ok());
    let mut uncoated = params.clone();
    uncoated["uncoated"] = json!(true);
    assert!(crate::check_params(command, &uncoated).is_ok());
    // A cross_section replaces the stack inputs, which are then optional at the catalog.
    let section_only = json!({"mode": "forward", "width_nm": 1, "cross_section": {"topology": "symmetric_stripline"}});
    assert!(crate::check_params(command, &section_only).is_ok());

    // The published schema states the two exclusive forms the handler enforces, as does the snapshot.
    let published = command.to_json();
    let forms = &published["params"]["oneOf"];
    assert_eq!(forms, &request_forms());
    let snapshot: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/command-contracts.json")).unwrap();
    let contract = &snapshot["commands"][CALCULATE_IMPEDANCE]["params"];
    assert_eq!(&contract["oneOf"], forms);
    assert_eq!(contract["allOf"], published["params"]["allOf"]);
    // The snapshot strips per-parameter descriptions from discovery.
    assert_eq!(contract["properties"]["cross_section"], cross_section_schema());
    assert_eq!(forms[0]["required"], json!(["cross_section"]));
    assert_eq!(forms[0]["properties"].as_object().unwrap().len(), STACK_INPUTS.len());
    assert!(STACK_INPUTS.iter().all(|name| forms[0]["properties"][name] == json!(false)));
    assert_eq!(forms[1]["required"], json!(["signal_layer", "reference_layers", "topology"]));
    assert_eq!(forms[1]["properties"], json!({"cross_section": false}));
    // Check only form selection here; the shared examples exercise the stack constraints.
    let matching_forms = |call: &Value| {
        let call = call.as_object().unwrap();
        let fits = |form: &Value| {
            form["required"].as_array().unwrap().iter().all(|name| call.contains_key(name.as_str().unwrap()))
                && form["properties"].as_object().unwrap().keys().all(|excluded| !call.contains_key(excluded))
        };
        forms.as_array().unwrap().iter().filter(|form| fits(form)).count()
    };
    assert_eq!(matching_forms(&params), 1);
    assert_eq!(matching_forms(&section_only), 1);
    assert_eq!(matching_forms(&json!({"mode": "forward", "width_nm": 1})), 0);
    for name in STACK_INPUTS {
        let mut mixed = section_only.clone();
        mixed[name] = json!(true);
        assert_eq!(matching_forms(&mixed), 0, "{name}");
    }
    let mut both = params.clone();
    both["cross_section"] = section_only["cross_section"].clone();
    assert_eq!(matching_forms(&both), 0);
    for (field, value) in [
        ("signal_layer", json!(Uuid::nil())),
        ("topology", json!("unknown")),
        ("mode", json!("reverse")),
        ("reference_layers", json!([])),
        ("reference_layers", json!([layers[1], layers[2], layers[3]])),
        ("reference_layers", json!([layers[1], layers[1]])),
        ("reference_layers", json!(["00000000-0000-0000-0000-00000000000a", "00000000-0000-0000-0000-00000000000A"])),
        ("reference_layers", json!(["00000000-0000-0000-0000-00000000000A"])),
        ("reference_layers", json!([Uuid::nil()])),
        ("width_nm", json!(0)),
        ("width_nm", json!(-1)),
        ("width_nm", json!(MAX_CENTER_NM + 1)),
        ("gap_nm", json!(0)),
        ("gap_nm", json!(-1)),
        ("gap_nm", json!(MAX_CENTER_NM + 1)),
        ("target_z0_milliohm", json!(0)),
        ("target_zdiff_milliohm", json!(-1)),
        ("selector", json!({"report_index": -1})),
        ("selector", json!({"report_index": u64::from(u32::MAX) + 1})),
        ("cover_height_nm", json!(0)),
        ("cover_height_nm", json!(100_000_001)),
        ("cover_dk_millionths", json!(1_000_000)),
        ("cover_dk_millionths", json!(1_000_000_001)),
        ("uncoated", json!("yes")),
        ("cross_section", json!("section")),
    ] {
        let mut invalid = params.clone();
        invalid[field] = value;
        assert!(matches!(crate::check_params(command, &invalid), Err(CommandError::InvalidParams(_))), "{invalid}");
    }
}

/// Both the catalog and the handler must reject noncanonical Serde representations before
/// a positional value can select a report or supply a confirmed section.
#[test]
fn command_requires_named_impedance_objects() {
    let command = crate::command(CALCULATE_IMPEDANCE).unwrap();
    let session = complete_stack(2);
    let layers = copper_layers(session.project().unwrap().board_setup().unwrap());
    let stack = serde_json::to_value(forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip)).unwrap();
    let trial = json!({"mode":"forward", "width_nm":100_000, "cross_section":hand_section()});
    for (base, path, invalid) in [
        (&stack, "/selector", json!([1_000_000_000])),
        (&stack, "/selector", json!({"basis":{"typical":null}})),
        (&stack, "/selector", json!({"value_kind":{"design":null}})),
        (&trial, "/cross_section/topology", json!({"surface_microstrip":null})),
        (&trial, "/cross_section/reference_spans/0", json!(["back", 100_000])),
        (&trial, "/cross_section/reference_spans/0/side", json!({"back":null})),
        (&trial, "/cross_section/cover/coated", json!([20_000, "request", 3_800_000, "request"])),
        (&trial, "/cross_section/cover/coated/height_source", json!({"request":null})),
        (&trial, "/cross_section/cover/coated/dk_source", json!({"stackup_mask":null})),
    ] {
        let mut params = base.clone();
        *params.pointer_mut(path).unwrap() = invalid;
        assert!(matches!(crate::check_params(command, &params), Err(CommandError::InvalidParams(_))), "{params}");
        assert!(matches!(session.board_calculate_impedance(&params), Err(CommandError::InvalidParams(_))), "{params}");
    }
}

/// These requests have valid field shapes but violate relationships between field values.
#[test]
fn command_checks_impedance_layer_and_span_relationships() {
    let mut session = complete_stack(2);
    let signal = copper_layers(session.project().unwrap().board_setup().unwrap())[0];
    let same_layer = json!({
        "signal_layer": signal, "reference_layers": [signal], "topology": "surface_microstrip",
        "mode": "forward", "width_nm": 100_000,
    });
    let unequal_spans = json!({
        "mode": "forward", "width_nm": 100_000,
        "cross_section": {
            "topology": "symmetric_stripline", "signal_copper_thickness_nm": 35_000, "dk_millionths": 4_000_000,
            "reference_spans": [
                {"side": "front", "dielectric_thickness_nm": 100_000},
                {"side": "back", "dielectric_thickness_nm": 120_000}
            ]
        }
    });
    for (params, reason) in [(same_layer, "signal_layer cannot also be a reference"), (unequal_spans, "requires equal span heights")] {
        let result = session.execute(CALCULATE_IMPEDANCE, &params);
        assert!(matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains(reason)), "{result:?}");
    }
}

/// Execute the same requests as the Draft 2020-12 discovery test. Without a stackup, a valid
/// layer request reports missing input; a confirmed section needs no stackup, but has no model.
/// Invalid requests must instead fail with the offending field, even without a stackup.
#[test]
fn command_matches_impedance_schema_examples() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../../../scripts/calculate_impedance_cases.json")).unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Impedance examples","create_board":true})).unwrap();
    for case in cases {
        let result = session.execute(CALCULATE_IMPEDANCE, &case["params"]);
        if let Some(field) = case["error"].as_str() {
            assert!(matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains(field)), "{case}: {result:?}");
        } else {
            let report = &result.unwrap()["impedance"];
            assert_eq!(report["status"], case["status"], "{case}");
            assert!(report.get("estimate").is_none(), "{case}");
            assert_eq!(report.get("cross_section"), case["params"].get("cross_section"), "{case}");
        }
    }
}

/// Differential `inverse_width` requires positive `gap_nm` and `target_zdiff_milliohm` (never
/// `target_z0_milliohm`); zero/negative/oversized `width_nm` and `gap_nm` are rejected across all
/// modes; and `selector.report_index` enforces a portable `u32` upper bound across native/wasm32.
#[test]
fn differential_inverse_width_positive_dimensions_and_u32_report_index_bounds() {
    let mut session = complete_stack(4);
    let setup = session.project().unwrap().board_setup().unwrap().clone();
    let layers = copper_layers(&setup);
    let selector = DielectricSelector { report_index: Some(0), ..Default::default() };

    let valid_diff_inv_width = ImpedanceRequest {
        signal_layer: layers[0],
        reference_layers: vec![layers[1]],
        topology: Topology::EdgeCoupledMicrostrip,
        mode: CalculationMode::InverseWidth,
        width_nm: None,
        gap_nm: Some(150_000),
        target_z0_milliohm: None,
        target_zdiff_milliohm: Some(100_000),
        selector: selector.clone(),
        model: None,
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    };
    let solver = RecordingSolver::default();
    let microstrip_reply = calculate_impedance(Some(&setup), &valid_diff_inv_width, &solver).unwrap();
    assert_eq!(microstrip_reply.status, CalculationStatus::Unsupported);
    assert_eq!(solver.0.borrow().len(), 1);

    let valid_stripline_inv_width = ImpedanceRequest {
        signal_layer: layers[1],
        reference_layers: vec![layers[0], layers[2]],
        topology: Topology::EdgeCoupledStripline,
        ..valid_diff_inv_width.clone()
    };
    let stripline_reply = calculate_impedance(Some(&setup), &valid_stripline_inv_width, &solver).unwrap();
    assert_eq!(stripline_reply.status, CalculationStatus::Unsupported);
    assert_eq!(solver.0.borrow().len(), 2);

    let valid_se_inv_width = ImpedanceRequest {
        signal_layer: layers[0],
        reference_layers: vec![layers[1]],
        topology: Topology::SurfaceMicrostrip,
        mode: CalculationMode::InverseWidth,
        width_nm: None,
        gap_nm: None,
        target_z0_milliohm: Some(50_000),
        target_zdiff_milliohm: None,
        selector: selector.clone(),
        model: None,
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    };
    assert!(calculate_impedance(Some(&setup), &valid_se_inv_width, &solver).is_ok());
    assert_eq!(solver.0.borrow().len(), 3);

    let valid_inv_gap = ImpedanceRequest {
        signal_layer: layers[0],
        reference_layers: vec![layers[1]],
        topology: Topology::EdgeCoupledMicrostrip,
        mode: CalculationMode::InverseGap,
        width_nm: Some(150_000),
        gap_nm: None,
        target_z0_milliohm: None,
        target_zdiff_milliohm: Some(100_000),
        selector: selector.clone(),
        model: None,
        cover_height_nm: None,
        cover_dk_millionths: None,
        uncoated: false,
    };
    assert!(calculate_impedance(Some(&setup), &valid_inv_gap, &solver).is_ok());
    assert_eq!(solver.0.borrow().len(), 4);

    let valid_se_forward = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);

    let invalid_requests = [
        // Differential InverseWidth with single-ended target (with or without gap) or missing gap/target
        ImpedanceRequest { gap_nm: None, target_z0_milliohm: Some(50_000), target_zdiff_milliohm: None, ..valid_diff_inv_width.clone() },
        ImpedanceRequest { target_z0_milliohm: Some(50_000), ..valid_diff_inv_width.clone() },
        ImpedanceRequest { gap_nm: None, ..valid_diff_inv_width.clone() },
        ImpedanceRequest { target_zdiff_milliohm: None, ..valid_diff_inv_width.clone() },
        ImpedanceRequest { gap_nm: None, target_z0_milliohm: Some(50_000), target_zdiff_milliohm: None, ..valid_stripline_inv_width.clone() },
        // Single-ended InverseWidth with differential target; InverseGap with single-ended target
        ImpedanceRequest { target_zdiff_milliohm: Some(100_000), ..valid_se_inv_width.clone() },
        ImpedanceRequest { target_z0_milliohm: Some(50_000), ..valid_inv_gap.clone() },
        // Unconditional positive width_nm/gap_nm enforcement across non-required modes and out-of-range values
        ImpedanceRequest { width_nm: Some(0), ..valid_se_inv_width.clone() },
        ImpedanceRequest { width_nm: Some(-10), ..valid_se_inv_width.clone() },
        ImpedanceRequest { width_nm: Some(MAX_CENTER_NM + 1), ..valid_se_inv_width.clone() },
        ImpedanceRequest { gap_nm: Some(0), ..valid_se_inv_width.clone() },
        ImpedanceRequest { gap_nm: Some(-10), ..valid_se_inv_width.clone() },
        ImpedanceRequest { gap_nm: Some(0), ..valid_se_forward.clone() },
        ImpedanceRequest { gap_nm: Some(-1), ..valid_se_forward.clone() },
        ImpedanceRequest { gap_nm: Some(MAX_CENTER_NM + 1), ..valid_se_forward },
        ImpedanceRequest { gap_nm: Some(0), ..valid_inv_gap.clone() },
        ImpedanceRequest { gap_nm: Some(-1), ..valid_inv_gap },
        ImpedanceRequest { gap_nm: Some(0), ..valid_diff_inv_width.clone() },
        ImpedanceRequest { width_nm: Some(0), ..valid_diff_inv_width.clone() },
        // Cover inputs: only on surface topologies, never with uncoated, within the mask bounds
        ImpedanceRequest { uncoated: true, ..valid_stripline_inv_width.clone() },
        ImpedanceRequest { cover_height_nm: Some(20_000), ..valid_stripline_inv_width.clone() },
        ImpedanceRequest { cover_height_nm: Some(20_000), uncoated: true, ..valid_se_inv_width.clone() },
        ImpedanceRequest { cover_height_nm: Some(0), ..valid_se_inv_width.clone() },
        ImpedanceRequest { cover_dk_millionths: Some(1_000_000), ..valid_se_inv_width.clone() },
    ];

    let before_inspect = session.inspect();
    let before_snapshot = session.snapshot().unwrap();
    let (before_revision, before_root) = (session.revision(), session.history_root_revision());
    for invalid in &invalid_requests {
        assert!(matches!(calculate_impedance(Some(&setup), invalid, &solver), Err(CommandError::InvalidParams(_))), "{invalid:?}");
        let params = serde_json::to_value(invalid).unwrap();
        assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &params), Err(CommandError::InvalidParams(_))), "{params}");
        assert_eq!(session.inspect(), before_inspect);
        assert_eq!((session.revision(), session.history_root_revision()), (before_revision, before_root));
        assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
    }
    assert_eq!(solver.0.borrow().len(), 4);

    // Command route accepts differential InverseWidth with gap_nm + target_zdiff_milliohm.
    let diff_params = serde_json::to_value(&valid_diff_inv_width).unwrap();
    let diff_cmd_reply = session.execute(CALCULATE_IMPEDANCE, &diff_params).unwrap();
    assert_eq!(diff_cmd_reply["impedance"]["status"], "unsupported");

    // Portable u32 selector.report_index boundary: u32::MAX yields missing_input, u32::MAX + 1 is InvalidParams.
    let mut boundary_params = serde_json::to_value(&valid_se_inv_width).unwrap();
    boundary_params["selector"] = json!({"report_index": u32::MAX});
    let max_u32_reply = session.execute(CALCULATE_IMPEDANCE, &boundary_params).unwrap();
    assert_eq!(max_u32_reply["impedance"]["status"], "missing_input");
    assert_eq!(max_u32_reply["impedance"]["missing_inputs"][0]["kind"], "missing_dielectric_report");

    let overflow_selector = json!({"report_index": u64::from(u32::MAX) + 1});
    assert!(matches!(serde_json::from_value::<DielectricSelector>(overflow_selector.clone()), Err(error) if error.is_data()));
    boundary_params["selector"] = overflow_selector;
    assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &boundary_params), Err(CommandError::InvalidParams(_))));
    assert_eq!(session.inspect(), before_inspect);
    assert_eq!((session.revision(), session.history_root_revision()), (before_revision, before_root));
    assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
}

/// Inner surface signals, crossed copper, non-bracketing stripline references and geometries
/// this interface cannot represent return `unsupported` (never `missing_input`) and never reach
/// the numeric solver, while unknown copper layer UUIDs return `InvalidParams`.
#[test]
fn invalid_reference_geometry_never_reaches_numeric_solver() {
    let mut session = complete_stack(4);
    let setup = session.project().unwrap().board_setup().unwrap().clone();
    let layers = copper_layers(&setup);
    let solver = RecordingSolver::default();
    for (topology, signal, references, reason) in [
        (Topology::SurfaceMicrostrip, 0, vec![3], "no intervening copper"),
        (Topology::SurfaceMicrostrip, 1, vec![0], "outer copper layer"),
        (Topology::EdgeCoupledMicrostrip, 1, vec![0], "outer copper layer"),
        (Topology::AsymmetricStripline, 1, vec![0, 3], "no intervening copper"),
        (Topology::AsymmetricStripline, 0, vec![1, 2], "strictly between the two reference layers"),
        (Topology::EmbeddedMicrostrip, 0, vec![1], "inner copper layer"),
        (Topology::EmbeddedMicrostrip, 1, vec![0], "non-reference side of the signal"),
        (Topology::SymmetricStripline, 1, vec![0, 2], "equal signal-to-reference heights"),
    ] {
        let request = forward_request(layers[signal], references.into_iter().map(|i| layers[i]).collect(), topology);
        let reply = calculate_impedance(Some(&setup), &request, &solver).unwrap();
        assert_eq!(reply.status, CalculationStatus::Unsupported, "{topology:?}");
        assert!(reply.estimate.is_none());
        assert!(reply.cross_section.is_none());
        assert!(reply.missing_inputs.is_empty(), "{reply:?}");
        assert!(reply.reasons.iter().any(|text| text.contains(reason)), "{reply:?}");
    }
    assert!(solver.0.borrow().is_empty());

    // Through the command route, unsupported stack geometry also reports `unsupported` with
    // `reasons` and omits `estimate`, `cross_section` and `missing_inputs`.
    let inner_surface = forward_request(layers[1], vec![layers[0]], Topology::SurfaceMicrostrip);
    let cmd_reply = session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(&inner_surface).unwrap()).unwrap();
    assert_eq!(cmd_reply["impedance"]["status"], "unsupported");
    assert!(cmd_reply["impedance"].get("estimate").is_none());
    assert!(cmd_reply["impedance"].get("cross_section").is_none());
    assert!(cmd_reply["impedance"].get("missing_inputs").is_none());
    assert!(cmd_reply["impedance"]["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()));

    // Unknown copper layer UUIDs are refused as `InvalidParams`, naming the offending field.
    let unknown = Uuid::from_u128(0xdead_beef);
    for (request, field) in [
        (forward_request(unknown, vec![layers[1]], Topology::SurfaceMicrostrip), "signal_layer"),
        (forward_request(layers[0], vec![unknown], Topology::SurfaceMicrostrip), "reference_layers"),
    ] {
        let err = calculate_impedance(Some(&setup), &request, &solver).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref msg) if msg.contains(field)), "{err:?}");
        let cmd_err = session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(&request).unwrap()).unwrap_err();
        assert!(matches!(cmd_err, CommandError::InvalidParams(ref msg) if msg.contains(field)), "{cmd_err:?}");
    }
    assert!(solver.0.borrow().is_empty());

    // Even when cover/material data is also missing, unsupported stack geometry still reports
    // `unsupported` rather than `missing_input`, matching `pcb.estimate_impedance`.
    let unmasked = stack_with_masks(4, false);
    let unmasked_setup = unmasked.project().unwrap().board_setup().unwrap();
    let unmasked_layers = copper_layers(unmasked_setup);
    for (signal, reference) in [(1, 0), (0, 3)] {
        let req = forward_request(unmasked_layers[signal], vec![unmasked_layers[reference]], Topology::SurfaceMicrostrip);
        let reply = calculate_impedance(Some(unmasked_setup), &req, &solver).unwrap();
        assert_eq!(reply.status, CalculationStatus::Unsupported, "{signal}->{reference}");
        assert!(reply.estimate.is_none() && reply.cross_section.is_none() && reply.missing_inputs.is_empty());
    }
    assert!(solver.0.borrow().is_empty());

    // The same stack supports surface microstrip on its back face with the adjacent reference.
    let back_surface = forward_request(layers[3], vec![layers[2]], Topology::SurfaceMicrostrip);
    let valid = calculate_impedance(Some(&setup), &back_surface, &solver).unwrap();
    assert_eq!(valid.estimate.as_ref().and_then(|est| est.z0_ohms), Some(50.0));
    assert_eq!(solver.0.borrow()[0][0].side, ReferenceSide::Front);
}

/// Reverse caller order and verify that the solver receives the physical side, gap ID and
/// independent height for each stripline reference, not a sum or caller-order mapping.
#[test]
fn stripline_keeps_the_height_and_gap_for_each_physical_side() {
    let session = complete_stack(4);
    let setup = session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(setup);
    let strata = &setup.stackup().strata;
    let (Stratum::Dielectric { id: front_gap, .. }, Stratum::Dielectric { id: back_gap, .. }) = (&strata[1], &strata[3]) else {
        panic!("expected front and back dielectric gaps");
    };
    let request = forward_request(layers[1], vec![layers[2], layers[0]], Topology::AsymmetricStripline);
    let solver = RecordingSolver::default();
    let result = calculate_impedance(Some(setup), &request, &solver).unwrap();
    assert_eq!(result.status, CalculationStatus::Estimated);
    assert_eq!(
        solver.0.into_inner(),
        vec![vec![
            CrossSectionSpan { side: ReferenceSide::Front, dielectric_thickness_nm: 120_000 },
            CrossSectionSpan { side: ReferenceSide::Back, dielectric_thickness_nm: 200_000 },
        ]]
    );
    let section = result.cross_section.as_ref().unwrap();
    assert_eq!((section.signal_copper_thickness_nm, section.dk_millionths, section.cover.as_ref()), (35_000, 4_200_000, None));
    let gaps = &result.inputs.dielectric_gaps;
    assert_eq!((gaps[0].side, gaps[0].reference_layer, gaps[0].stratum_id), (ReferenceSide::Front, layers[0], *front_gap));
    assert_eq!((gaps[1].side, gaps[1].reference_layer, gaps[1].stratum_id), (ReferenceSide::Back, layers[2], *back_gap));
}

/// Neither omission nor an empty selector picks the sole Dk; an explicit report index or
/// unique condition on the same complete setup makes it available to the solver.
#[test]
fn one_dk_report_still_requires_an_explicit_selector() {
    let mut session = complete_stack(2);
    let setup = session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(setup);
    let mut request = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    let solver = RecordingSolver::default();
    request.selector = DielectricSelector::default();
    let unselected = calculate_impedance(Some(setup), &request, &solver).unwrap();
    assert_eq!(unselected.status, CalculationStatus::MissingInput);
    assert_eq!(unselected.missing_inputs[0].kind, UnresolvedReason::DielectricSelectorRequired);
    assert!(unselected.estimate.is_none());
    assert!(solver.0.borrow().is_empty());

    for selector in [
        DielectricSelector { report_index: Some(0), ..Default::default() },
        DielectricSelector { frequency_hz: Some(1_000_000_000), ..Default::default() },
    ] {
        request.selector = selector;
        let explicit = calculate_impedance(Some(setup), &request, &solver).unwrap();
        assert_eq!(explicit.estimate.as_ref().and_then(|est| est.z0_ohms), Some(50.0));
        let inputs = &explicit.inputs;
        assert_eq!(inputs.dielectric_gaps[0].report_index, Some(0));
        assert_eq!(inputs.substrate_dk.dk_millionths, Some(4_200_000));
    }
    assert_eq!(solver.0.borrow().len(), 2);
    let mut params = serde_json::to_value(request).unwrap();
    params.as_object_mut().unwrap().remove("selector");
    let omitted = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(omitted["impedance"]["missing_inputs"][0]["kind"], "dielectric_selector_required");
    params["selector"] = json!({});
    let empty = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(empty["impedance"]["missing_inputs"][0]["kind"], "dielectric_selector_required");
}

/// Reject zero Hz on the typed route, and reject zero and explicitly null criteria at the
/// catalog and command boundaries. Minimum positive Hz and zero-based index remain valid.
#[test]
fn selector_rejects_zero_frequency_and_explicit_null_members() {
    let mut session = complete_stack(2);
    let setup = session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(setup);
    let mut request = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    request.selector.frequency_hz = Some(0);
    assert!(matches!(calculate_impedance(Some(setup), &request, &StubRangeSolver), Err(CommandError::InvalidParams(_))));
    let mut params = serde_json::to_value(request).unwrap();
    let before_inspect = session.inspect();
    let before_snapshot = session.snapshot().unwrap();
    let (before_revision, before_root) = (session.revision(), session.history_root_revision());
    for bad in [
        json!({"frequency_hz": 0}),
        json!({"frequency_hz": null}),
        json!({"axis": null}),
        json!({"value_kind": null}),
        json!({"method": null}),
        json!({"basis": null}),
        json!({"report_index": null}),
    ] {
        assert!(matches!(serde_json::from_value::<DielectricSelector>(bad.clone()), Err(error) if error.is_data()), "{bad}");
        params["selector"] = bad;
        assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &params), Err(CommandError::InvalidParams(_))), "{params}");
        assert_eq!(session.inspect(), before_inspect);
        assert_eq!((session.revision(), session.history_root_revision()), (before_revision, before_root));
        assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
    }
    params["selector"] = json!({"frequency_hz": 1, "report_index": 0, "axis": "z"});
    let reply = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(reply["impedance"]["missing_inputs"][0]["kind"], "missing_dielectric_report");
    params["selector"]["frequency_hz"] = json!(1_000_000_000);
    let reply = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(reply["impedance"]["status"], "unsupported");
}

/// A surface microstrip cross-section built by hand, with a cover given in the request.
fn hand_section() -> CrossSection {
    CrossSection {
        topology: Topology::SurfaceMicrostrip,
        signal_copper_thickness_nm: 35_000,
        dk_millionths: 4_200_000,
        reference_spans: vec![CrossSectionSpan { side: ReferenceSide::Back, dielectric_thickness_nm: 200_000 }],
        cover: Some(CoverState::Coated(Cover {
            height_nm: 20_000,
            height_source: CoverSource::Request,
            dk_millionths: 3_800_000,
            dk_source: CoverSource::Request,
        })),
    }
}

/// A forward single-ended trial at one width.
fn width_trial(width_nm: i64) -> Trial {
    Trial { mode: CalculationMode::Forward, width_nm: Some(width_nm), gap_nm: None, target_z0_milliohm: None, target_zdiff_milliohm: None }
}

/// Project independence: a cross-section built by hand is evaluated with no project, session or
/// stackup; only the trial width varies between calls, and an incomplete cross-section is refused
/// naming the missing or invalid field instead of being defaulted.
#[test]
fn hand_built_cross_section_needs_no_project_and_refuses_missing_fields_by_name() {
    let section = hand_section();
    let solver = RecordingSolver::default();
    let first = calculate_cross_section(&section, &width_trial(300_000), &solver).unwrap();
    assert_eq!(first.status, CalculationStatus::Estimated);
    let est = first.estimate.as_ref().unwrap();
    assert_eq!((est.z0_ohms, est.width_nm), (Some(50.0), Some(300_000)));
    assert_eq!(first.section_source, SectionSource::Request);
    assert_eq!(first.cross_section.as_ref(), Some(&section));
    assert_eq!(first.inputs.copper_thickness_nm, LengthInput::from_request(35_000));
    assert_eq!(first.inputs.height_nm, Some(LengthInput::from_request(200_000)));
    assert_eq!(first.inputs.substrate_dk, DkInput::from_request(4_200_000));
    assert_eq!(first.inputs.cover.as_ref().map(|c| c.source.as_str()), Some("request"));
    let second = calculate_cross_section(&section, &width_trial(2_000_000), &solver).unwrap();
    assert_eq!(second.status, CalculationStatus::Unsupported);
    assert!(second.estimate.is_none());
    assert_eq!(second.trial, width_trial(2_000_000));
    assert_eq!(second.cross_section.as_ref(), Some(&section));
    assert_eq!(solver.0.borrow().as_slice(), [section.reference_spans.clone(), section.reference_spans.clone()]);

    // The wire form round-trips, and a decoded cross-section missing a field names it.
    let wire = serde_json::to_value(&section).unwrap();
    assert_eq!(wire["cover"]["coated"]["height_source"], "request");
    assert_eq!(serde_json::from_value::<CrossSection>(wire.clone()).unwrap(), section);
    for field in ["topology", "signal_copper_thickness_nm", "dk_millionths", "reference_spans"] {
        let mut missing = wire.clone();
        missing.as_object_mut().unwrap().remove(field);
        let error = serde_json::from_value::<CrossSection>(missing).unwrap_err().to_string();
        assert!(error.contains(&format!("missing field `{field}`")), "{error}");
    }
    let mut missing_cover_dk = wire.clone();
    missing_cover_dk["cover"]["coated"].as_object_mut().unwrap().remove("dk_source");
    let error = serde_json::from_value::<CrossSection>(missing_cover_dk).unwrap_err().to_string();
    assert!(error.contains("missing field `dk_source`"), "{error}");

    // Typed values that are incomplete or inconsistent are refused by field name, never defaulted.
    let stripline_span = vec![
        CrossSectionSpan { side: ReferenceSide::Front, dielectric_thickness_nm: 120_000 },
        CrossSectionSpan { side: ReferenceSide::Back, dielectric_thickness_nm: 200_000 },
    ];
    for (bad, field) in [
        (CrossSection { cover: None, ..section.clone() }, "cross_section.cover"),
        (CrossSection { dk_millionths: 0, ..section.clone() }, "cross_section.dk_millionths"),
        (CrossSection { signal_copper_thickness_nm: 0, ..section.clone() }, "cross_section.signal_copper_thickness_nm"),
        (CrossSection { reference_spans: Vec::new(), ..section.clone() }, "cross_section.reference_spans"),
        (
            CrossSection { reference_spans: stripline_span[..1].to_vec(), topology: Topology::AsymmetricStripline, cover: None, ..section.clone() },
            "cross_section.reference_spans",
        ),
        (CrossSection { reference_spans: stripline_span.clone(), topology: Topology::AsymmetricStripline, ..section.clone() }, "cross_section.cover"),
        (
            CrossSection { reference_spans: stripline_span.clone(), topology: Topology::SymmetricStripline, cover: None, ..section.clone() },
            "symmetric_stripline",
        ),
        (CrossSection { topology: Topology::EmbeddedMicrostrip, ..section.clone() }, "embedded_microstrip"),
        (
            CrossSection {
                cover: Some(CoverState::Coated(Cover {
                    height_nm: 0,
                    height_source: CoverSource::Request,
                    dk_millionths: 3_800_000,
                    dk_source: CoverSource::Request,
                })),
                ..section.clone()
            },
            "cross_section.cover.height_nm",
        ),
    ] {
        let refused = calculate_cross_section(&bad, &width_trial(300_000), &solver);
        assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains(field)), "{field}: {refused:?}");
    }
    assert!(matches!(calculate_cross_section(&section, &width_trial(0), &solver), Err(CommandError::InvalidParams(_))));
    assert_eq!(solver.0.borrow().len(), 2);

    // A declared uncoated surface is a complete cover assumption.
    let uncoated = CrossSection { cover: Some(CoverState::Uncoated), ..section };
    assert_eq!(serde_json::to_value(&uncoated).unwrap()["cover"], "uncoated");
    let bare_result = calculate_cross_section(&uncoated, &width_trial(300_000), &solver).unwrap();
    assert_eq!(bare_result.status, CalculationStatus::Estimated);
    assert_eq!(bare_result.inputs.cover.as_ref().map(|c| c.source.as_str()), Some("none"));
}

/// The cover used lands in the result with the source of each value: the stackup mask through the
/// laminate-to-cover rule, or the request per value. A missing mask names each missing value.
#[test]
fn cover_height_and_dk_report_their_source_and_missing_values_are_named() {
    let session = complete_stack(2);
    let setup = session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(setup);
    let front = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    let cover_of = |result: &ImpedanceResult| result.cross_section.as_ref().and_then(|section| section.cover.clone());
    let coated =
        |height_nm, height_source, dk_millionths, dk_source| Some(CoverState::Coated(Cover { height_nm, height_source, dk_millionths, dk_source }));
    let (mask, request) = (CoverSource::StackupMask, CoverSource::Request);

    let from_mask = calculate_impedance(Some(setup), &front, &StubRangeSolver).unwrap();
    assert_eq!(from_mask.status, CalculationStatus::Estimated);
    assert_eq!(cover_of(&from_mask), coated(20_000, mask, 3_800_000, mask));
    assert_eq!(from_mask.method.cover_rule, LAMINATE_TO_COVER_RULE);
    let mask_input = from_mask.inputs.cover.as_ref().unwrap();
    assert_eq!(mask_input.source, "stackup_mask");
    assert_eq!(mask_input.rule.as_deref(), Some(MASK_RULE));
    assert_eq!((mask_input.mask_thickness_nm, mask_input.thickness_nm, mask_input.dk_millionths), (Some(20_000), Some(20_000), Some(3_800_000)));

    let back = forward_request(layers[1], vec![layers[0]], Topology::SurfaceMicrostrip);
    assert_eq!(cover_of(&calculate_impedance(Some(setup), &back, &StubRangeSolver).unwrap()), coated(25_000, mask, 3_500_000, mask));

    let height_override = ImpedanceRequest { cover_height_nm: Some(15_000), ..front.clone() };
    let overridden = calculate_impedance(Some(setup), &height_override, &StubRangeSolver).unwrap();
    assert_eq!(cover_of(&overridden), coated(15_000, request, 3_800_000, mask));
    let mixed_sources = CoverInputs {
        source: "mixed".to_owned(),
        rule: Some(MASK_RULE.to_owned()),
        rule_text: Some(LAMINATE_TO_COVER_RULE.to_owned()),
        mask_thickness_nm: Some(20_000),
        thickness_nm: Some(15_000),
        height_source: Some(request),
        dk_millionths: Some(3_800_000),
        dk_source: Some(mask),
        reason: None,
    };
    assert_eq!(overridden.inputs.cover.as_ref(), Some(&mixed_sources));
    let bare = calculate_impedance(Some(setup), &ImpedanceRequest { uncoated: true, ..front.clone() }, &StubRangeSolver).unwrap();
    assert_eq!(bare.inputs.cover.as_ref().map(|c| c.source.as_str()), Some("none"));
    let both = ImpedanceRequest { cover_height_nm: Some(15_000), cover_dk_millionths: Some(3_300_000), ..front.clone() };
    assert_eq!(cover_of(&calculate_impedance(Some(setup), &both, &StubRangeSolver).unwrap()), coated(15_000, request, 3_300_000, request));
    let uncoated = ImpedanceRequest { uncoated: true, ..front.clone() };
    assert_eq!(cover_of(&calculate_impedance(Some(setup), &uncoated, &StubRangeSolver).unwrap()), Some(CoverState::Uncoated));

    // The pair topology on the same surface reads the same mask.
    let pair = forward_request(layers[0], vec![layers[1]], Topology::EdgeCoupledMicrostrip);
    assert_eq!(cover_of(&calculate_impedance(Some(setup), &pair, &StubRangeSolver).unwrap()), coated(20_000, mask, 3_800_000, mask));

    // With no mask recorded, each missing cover value is named and no estimate is produced.
    let unmasked_session = stack_with_masks(2, false);
    let unmasked = unmasked_session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(unmasked);
    let front = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    let solver = RecordingSolver::default();
    let missing = calculate_impedance(Some(unmasked), &front, &solver).unwrap();
    assert_eq!(missing.status, CalculationStatus::MissingInput);
    assert!(missing.estimate.is_none());
    assert!(missing.cross_section.is_none());
    let kinds: Vec<_> = missing.missing_inputs.iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, [UnresolvedReason::MissingCoverHeight, UnresolvedReason::MissingCoverDk]);
    assert!(missing.missing_inputs.iter().all(|entry| entry.stratum_id == Some(layers[0])));
    assert_eq!(missing.inputs.cover.as_ref(), Some(&CoverInputs { source: "unknown".to_owned(), ..CoverInputs::default() }));
    // A known cover value keeps its source on a missing_input result; the cross-section stays absent.
    let half = calculate_impedance(Some(unmasked), &ImpedanceRequest { cover_height_nm: Some(15_000), ..front.clone() }, &solver).unwrap();
    assert_eq!(half.status, CalculationStatus::MissingInput);
    assert_eq!(half.missing_inputs.iter().map(|entry| entry.kind).collect::<Vec<_>>(), [UnresolvedReason::MissingCoverDk]);
    assert!(half.cross_section.is_none());
    let half_cover = CoverInputs { source: "unknown".to_owned(), thickness_nm: Some(15_000), height_source: Some(request), ..CoverInputs::default() };
    assert_eq!(half.inputs.cover.as_ref(), Some(&half_cover));
    let half_json = serde_json::to_value(&half).unwrap();
    assert_eq!(half_json["inputs"]["cover"], json!({"source": "unknown", "thickness_nm": 15_000, "height_source": "request"}));
    let dk_only = calculate_impedance(Some(unmasked), &ImpedanceRequest { cover_dk_millionths: Some(3_300_000), ..front.clone() }, &solver).unwrap();
    assert_eq!(dk_only.missing_inputs.iter().map(|entry| entry.kind).collect::<Vec<_>>(), [UnresolvedReason::MissingCoverHeight]);
    assert!(dk_only.cross_section.is_none());
    let dk_cover = CoverInputs { source: "unknown".to_owned(), dk_millionths: Some(3_300_000), dk_source: Some(request), ..CoverInputs::default() };
    assert_eq!(dk_only.inputs.cover.as_ref(), Some(&dk_cover));
    // With no board setup, the request's own cover values are still reported.
    let no_setup = calculate_impedance(None, &ImpedanceRequest { cover_height_nm: Some(15_000), ..front.clone() }, &solver).unwrap();
    assert_eq!(no_setup.status, CalculationStatus::MissingInput);
    assert_eq!(no_setup.inputs.cover.as_ref(), Some(&half_cover));
    assert!(solver.0.borrow().is_empty());
    let given = ImpedanceRequest { cover_height_nm: Some(15_000), cover_dk_millionths: Some(3_300_000), ..front.clone() };
    assert_eq!(cover_of(&calculate_impedance(Some(unmasked), &given, &solver).unwrap()), coated(15_000, request, 3_300_000, request));
    let declared = calculate_impedance(Some(unmasked), &ImpedanceRequest { uncoated: true, ..front }, &solver).unwrap();
    assert_eq!(declared.status, CalculationStatus::Estimated);
    assert_eq!(solver.0.borrow().len(), 2);
}

/// The command returns the confirmed cross-section and accepts it back with only the trial changed,
/// without editing the project or history; mixed inputs and missing fields are refused by name.
#[test]
fn command_round_trips_the_cross_section_read_only() {
    let mut session = complete_stack(2);
    let layers = copper_layers(session.project().unwrap().board_setup().unwrap());
    let before_inspect = session.inspect();
    let before_snapshot = session.snapshot().unwrap();
    let (before_revision, before_root) = (session.revision(), session.history_root_revision());
    let params = serde_json::to_value(forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip)).unwrap();
    let first = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    let section = first["impedance"]["cross_section"].clone();
    assert_eq!(first["impedance"]["status"], "unsupported");
    assert_eq!(first["impedance"]["section_source"], "board_stackup");
    assert_eq!(section["cover"]["coated"]["height_source"], "stackup_mask");

    let trial = json!({"cross_section": section, "mode": "forward", "width_nm": 250_000, "model": "caller preference"});
    let again = session.execute(CALCULATE_IMPEDANCE, &trial).unwrap();
    let result = &again["impedance"];
    assert_eq!(result["status"], "unsupported");
    assert_eq!(result["section_source"], "request");
    assert_eq!(result["cross_section"], section);
    assert_eq!(result["trial"], json!({"mode": "forward", "width_nm": 250_000}));
    assert_eq!(result["requested_model"], "caller preference");
    assert_eq!(result["method"]["name"], UNREGISTERED_METHOD);
    assert_eq!(result["inputs"]["copper_thickness_nm"], json!({"value": 35_000, "source": "request"}));
    assert_eq!(result["inputs"]["height_nm"], json!({"value": 120_000, "source": "request"}));
    assert_eq!(result["inputs"]["substrate_dk"], json!({"dk_millionths": 4_200_000, "source": "request"}));
    assert_eq!(result["inputs"]["cover"]["source"], "stackup_mask");

    for (field, value) in [
        ("signal_layer", json!(layers[0])),
        ("reference_layers", json!([layers[1]])),
        ("topology", json!("surface_microstrip")),
        ("selector", json!({"report_index": 0})),
        ("cover_height_nm", json!(15_000)),
        ("cover_dk_millionths", json!(3_300_000)),
        ("uncoated", json!(true)),
    ] {
        let mut mixed = trial.clone();
        mixed[field] = value;
        let refused = session.execute(CALCULATE_IMPEDANCE, &mixed);
        assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains(field)), "{field}: {refused:?}");
    }
    let mut missing = trial.clone();
    missing["cross_section"].as_object_mut().unwrap().remove("dk_millionths");
    let refused = session.execute(CALCULATE_IMPEDANCE, &missing);
    assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains("dk_millionths")), "{refused:?}");
    let mut no_cover = trial.clone();
    no_cover["cross_section"].as_object_mut().unwrap().remove("cover");
    let refused = session.execute(CALCULATE_IMPEDANCE, &no_cover);
    assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains("cross_section.cover")), "{refused:?}");
    for field in ["signal_layer", "reference_layers", "topology"] {
        let mut stack = params.clone();
        stack.as_object_mut().unwrap().remove(field);
        let refused = session.execute(CALCULATE_IMPEDANCE, &stack);
        assert!(matches!(&refused, Err(CommandError::InvalidParams(message)) if message.contains(field)), "{field}: {refused:?}");
    }

    assert_eq!(session.inspect(), before_inspect);
    assert_eq!((session.revision(), session.history_root_revision()), (before_revision, before_root));
    assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
}

/// A solver that returns one fixed state with a number, for the listed structures only.
struct FixedSolver {
    status: Option<CalculationStatus>,
    z0_ohms: Option<f64>,
    in_range: Option<bool>,
    method_in_range: Option<bool>,
    supported: Vec<Topology>,
    calls: RefCell<usize>,
}

impl FixedSolver {
    fn new(status: Option<CalculationStatus>) -> Self {
        Self { status, z0_ohms: Some(50.0), in_range: None, method_in_range: None, supported: Topology::ALL.to_vec(), calls: RefCell::new(0) }
    }
}

impl ImpedanceSolver for FixedSolver {
    fn method(&self) -> MethodBlock {
        let mut method = MethodBlock { supported_structures: self.supported.clone(), ..stub_method() };
        method.validity.in_range = self.method_in_range;
        method
    }

    fn solve(&self, _section: &CrossSection, trial: &Trial) -> SolverOutput {
        *self.calls.borrow_mut() += 1;
        SolverOutput { status: self.status, in_range: self.in_range, z0_ohms: self.z0_ohms, width_nm: trial.width_nm, ..SolverOutput::default() }
    }
}

/// Estimated, qualified and external results are distinct states with their own labels; any
/// other answer, a number state without a number or outside the method's validity range, or a
/// structure outside the method's supported structures is `unsupported` with no estimate.
#[test]
fn result_states_are_distinct_and_unsupported_structures_never_reach_the_solver() {
    let section = hand_section();
    let trial = width_trial(300_000);
    for (status, unverified, label) in [
        (CalculationStatus::Estimated, true, UNVERIFIED_LABEL),
        (CalculationStatus::Qualified, false, QUALIFIED_LABEL),
        (CalculationStatus::External, false, EXTERNAL_LABEL),
    ] {
        let result = calculate_cross_section(&section, &trial, &FixedSolver::new(Some(status))).unwrap();
        let z0 = result.estimate.as_ref().and_then(|est| est.z0_ohms);
        assert_eq!((result.status, result.unverified, result.label.as_str(), z0), (status, unverified, label, Some(50.0)));
        assert!(result.reasons.is_empty());
        let wire = serde_json::to_value(&result).unwrap();
        assert_eq!(wire["status"], serde_json::to_value(status).unwrap());
        assert_eq!(wire["reasons"], json!([]));
        assert_eq!(wire["estimate"]["z0_ohms"], json!(50.0));
        assert!(wire.get("trust").is_none() && wire.get("model").is_none());
        let in_range = calculate_cross_section(&section, &trial, &FixedSolver { in_range: Some(true), ..FixedSolver::new(Some(status)) }).unwrap();
        assert_eq!(
            (in_range.status, in_range.estimate.as_ref().and_then(|est| est.z0_ohms), in_range.method.validity.in_range),
            (status, Some(50.0), Some(true))
        );

        // A number state the solver marks outside its validity range never carries an estimate.
        let outside = FixedSolver { in_range: Some(false), ..FixedSolver::new(Some(status)) };
        let result = calculate_cross_section(&section, &trial, &outside).unwrap();
        assert_eq!(result.status, CalculationStatus::Unsupported);
        assert!(result.estimate.is_none());
        assert_eq!(result.method.validity.in_range, Some(false));
        assert!(result.unverified);
        assert!(result.reasons.iter().any(|text| text.contains("outside its validity range")), "{result:?}");
        assert_eq!(*outside.calls.borrow(), 1);
        let wire = serde_json::to_value(&result).unwrap();
        assert!(wire.get("estimate").is_none(), "{wire}");

        // Range membership comes only from the solver's answer for this section: a static flag in the
        // method block is never reported, so a number state never sits beside `in_range: false`.
        for (method_flag, answer) in [(Some(false), None), (Some(true), None), (Some(true), Some(false)), (Some(false), Some(true))] {
            let solver = FixedSolver { method_in_range: method_flag, in_range: answer, ..FixedSolver::new(Some(status)) };
            let result = calculate_cross_section(&section, &trial, &solver).unwrap();
            assert_eq!(result.method.validity.in_range, answer, "{method_flag:?} {answer:?}");
            if answer == Some(false) {
                assert_eq!((result.status, &result.estimate), (CalculationStatus::Unsupported, &None));
            } else {
                assert_eq!((result.status, result.estimate.as_ref().and_then(|est| est.z0_ohms)), (status, Some(50.0)));
            }
            assert!(!(result.status.has_number() && result.method.validity.in_range == Some(false)), "{result:?}");
        }
    }
    for (solver, reason) in [
        (FixedSolver::new(Some(CalculationStatus::Unsupported)), "the method gave no reason"),
        (FixedSolver::new(Some(CalculationStatus::MissingInput)), "no result state"),
        (FixedSolver::new(None), "no result state"),
        (FixedSolver { z0_ohms: None, ..FixedSolver::new(Some(CalculationStatus::Qualified)) }, "no finite positive result"),
        (FixedSolver { z0_ohms: Some(f64::NAN), ..FixedSolver::new(Some(CalculationStatus::External)) }, "no finite positive result"),
    ] {
        let result = calculate_cross_section(&section, &trial, &solver).unwrap();
        assert_eq!(result.status, CalculationStatus::Unsupported);
        assert!(result.estimate.is_none());
        assert!(result.unverified);
        assert!(result.reasons.iter().any(|text| text.contains(reason)), "{result:?}");
        assert_eq!(*solver.calls.borrow(), 1);
    }
    let stripline_only = FixedSolver { supported: vec![Topology::SymmetricStripline], ..FixedSolver::new(Some(CalculationStatus::Qualified)) };
    let result = calculate_cross_section(&section, &trial, &stripline_only).unwrap();
    assert_eq!((result.status, &result.estimate), (CalculationStatus::Unsupported, &None));
    assert!(result.reasons.iter().any(|text| text.contains("does not support surface_microstrip")), "{result:?}");
    assert_eq!(*stripline_only.calls.borrow(), 0);

    // The base interface registers no method: every structure is unsupported and nothing is computed.
    let base = calculate_cross_section(&section, &trial, &UnimplementedModelSolver).unwrap();
    assert_eq!((base.status, &base.estimate, base.method.name.as_str()), (CalculationStatus::Unsupported, &None, UNREGISTERED_METHOD));
    assert!(base.method.supported_structures.is_empty());
}

/// Both `pcb.estimate_impedance` and `pcb.calculate_impedance` share the same result envelope,
/// status vocabulary, `reasons`, `inputs` provenance keys and cover rule, `method` keys and
/// `estimate` shape.
#[test]
fn calculate_impedance_and_estimate_impedance_share_result_contract() {
    let mut masked_session = complete_stack(2);
    // Use h = 300 um so t/h = 35/300 (0.117) and c/h = 20/300 (0.067) lie inside
    // `pcb.estimate_impedance`'s validated scope.
    let mut setup_json = serde_json::to_value(masked_session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(300_000);
    apply_setup(&mut masked_session, setup_json);
    let board = masked_session.project().unwrap().board_target().unwrap().board;
    let layers = copper_layers(masked_session.project().unwrap().board_setup().unwrap());

    let est_reply = masked_session.execute(ESTIMATE_IMPEDANCE, &json!({"board": board, "side": "front", "width_nm": 450_000})).unwrap();
    let mut calc_req = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    calc_req.width_nm = Some(450_000);
    let calc_reply = masked_session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(&calc_req).unwrap()).unwrap();
    // Both commands return the same top-level envelope: {revision, impedance}.
    assert_eq!(est_reply.as_object().unwrap().len(), 2);
    assert_eq!(calc_reply.as_object().unwrap().len(), 2);
    assert!(est_reply.get("revision").is_some() && calc_reply.get("revision").is_some());

    let (est, calc) = (&est_reply["impedance"], &calc_reply["impedance"]);
    assert_eq!((&est["version"], &calc["version"]), (&json!(REPORT_VERSION), &json!(REPORT_VERSION)));
    assert_eq!(est["board"], calc["board"]);
    assert_eq!(calc["board"]["board"], json!(board));
    assert_eq!(est["status"], "estimated");
    assert_eq!(est["reasons"], json!([]));
    assert_eq!(calc["status"], "unsupported");
    assert!(calc["reasons"].as_array().is_some_and(|reasons| !reasons.is_empty()));
    assert!(est["estimate"]["z0_ohms"].is_f64());
    assert!(calc.get("estimate").is_none());

    // With a plugged-in solver, `calculate_impedance` also uses `status: "estimated"`,
    // `reasons: []`, and `estimate.z0_ohms`.
    let solved =
        serde_json::to_value(calculate_impedance(masked_session.project().unwrap().board_setup(), &calc_req, &StubRangeSolver).unwrap()).unwrap();
    assert_eq!(solved["status"], "estimated");
    assert_eq!(solved["reasons"], json!([]));
    assert!(solved["estimate"]["z0_ohms"].is_f64());

    // Shared `inputs` provenance keys and stackup/mask values agree on the same board setup.
    for key in ["height_nm", "copper_thickness_nm", "substrate_dk", "cover"] {
        assert!(est["inputs"].get(key).is_some(), "estimate missing inputs.{key}");
        assert!(calc["inputs"].get(key).is_some(), "calculate missing inputs.{key}");
    }
    assert_eq!(est["inputs"]["height_nm"]["value"], calc["inputs"]["height_nm"]["value"]);
    assert_eq!(est["inputs"]["height_nm"]["source"], calc["inputs"]["height_nm"]["source"]);
    assert_eq!(est["inputs"]["copper_thickness_nm"]["value"], calc["inputs"]["copper_thickness_nm"]["value"]);
    assert_eq!(est["inputs"]["copper_thickness_nm"]["source"], calc["inputs"]["copper_thickness_nm"]["source"]);
    assert_eq!(est["inputs"]["substrate_dk"]["dk_millionths"], calc["inputs"]["substrate_dk"]["dk_millionths"]);
    assert_eq!(est["inputs"]["substrate_dk"]["source"], calc["inputs"]["substrate_dk"]["source"]);
    assert_eq!(est["inputs"]["cover"]["source"], "stackup_mask");
    assert_eq!(calc["inputs"]["cover"]["source"], "stackup_mask");
    assert_eq!(est["inputs"]["cover"]["rule"], MASK_RULE);
    assert_eq!(calc["inputs"]["cover"]["rule"], MASK_RULE);
    assert_eq!(est["inputs"]["cover"]["thickness_nm"], calc["inputs"]["cover"]["thickness_nm"]);
    assert_eq!(est["inputs"]["cover"]["dk_millionths"], calc["inputs"]["cover"]["dk_millionths"]);

    // Shared `method` keys exist on both reports.
    for key in ["name", "sources", "assumptions"] {
        assert!(est["method"].get(key).is_some(), "estimate missing method.{key}");
        assert!(calc["method"].get(key).is_some(), "calculate missing method.{key}");
    }

    // With no recorded mask, both commands report `missing_input`, `reasons` and `inputs.cover.source == "unknown"`.
    let mut unmasked_session = stack_with_masks(2, false);
    let unmasked_board = unmasked_session.project().unwrap().board_target().unwrap().board;
    let unmasked_layers = copper_layers(unmasked_session.project().unwrap().board_setup().unwrap());
    let est_missing = unmasked_session.execute(ESTIMATE_IMPEDANCE, &json!({"board": unmasked_board, "side": "front", "width_nm": 200_000})).unwrap();
    let calc_missing = unmasked_session
        .execute(
            CALCULATE_IMPEDANCE,
            &serde_json::to_value(forward_request(unmasked_layers[0], vec![unmasked_layers[1]], Topology::SurfaceMicrostrip)).unwrap(),
        )
        .unwrap();
    assert_eq!((&est_missing["impedance"]["status"], &calc_missing["impedance"]["status"]), (&json!("missing_input"), &json!("missing_input")));
    assert_eq!(
        (&est_missing["impedance"]["inputs"]["cover"]["source"], &calc_missing["impedance"]["inputs"]["cover"]["source"]),
        (&json!("unknown"), &json!("unknown"))
    );
    assert!(est_missing["impedance"].get("estimate").is_none());
    assert!(calc_missing["impedance"].get("estimate").is_none());
}

/// Compare `x * denominator` with `numerator` exactly, for a positive finite `x`.
fn exact_scaled_cmp(x: f64, denominator: u128, numerator: u128) -> std::cmp::Ordering {
    assert!(x.is_finite() && x > 0.0, "{x}");
    let bits = x.to_bits();
    let (exponent, fraction) = (((bits >> 52) & 0x7ff) as i32, u128::from(bits & ((1 << 52) - 1)));
    let (mantissa, power) = if exponent == 0 { (fraction, -1074) } else { (fraction | 1 << 52, exponent - 1075) };
    if power >= 0 { ((mantissa << power) * denominator).cmp(&numerator) } else { (mantissa * denominator).cmp(&(numerator << -power)) }
}

/// The interval from a method's error bound always contains the exact interval, so a bound that
/// touches a band edge is too close to call; a zero bound is the exact point.
#[test]
fn error_limit_interval_is_rounded_outward_and_exact_at_zero_error() {
    let limits = |ppm| ErrorLimits { max_relative_error_ppm: ppm, reference: "test".to_owned() };
    // 123 ohm at 2.5%: the exact lower bound 123 / 1.025 is 120 ohm, the band's upper edge.
    let touching = limits(25_000).interval(123.).unwrap();
    let (lower, upper) = touching.endpoints();
    assert!(lower <= 120. && upper >= 123. / 0.975, "{lower} {upper}");
    assert_eq!(compare_to_band(touching, ImpedanceInterval::new(100., 120.).unwrap()), BandDecision::TooCloseToCall);
    assert_eq!(limits(0).interval(123.).unwrap().endpoints(), (123., 123.));
    assert_eq!(limits(0).interval(50.0_f64.next_up()).unwrap().endpoints(), (50.0_f64.next_up(), 50.0_f64.next_up()));
    assert_eq!(limits(1_000_000).interval(123.), None);
    assert_eq!(limits(25_000).interval(0.), None);
    assert_eq!(limits(25_000).interval(f64::NAN), None);

    // Directed binary64 neighbors of the exact input times 40/41 and 40/39,
    // independently computed with rational arithmetic.
    let huge = limits(25_000).interval(1e303).unwrap().endpoints();
    assert_eq!((huge.0.to_bits(), huge.1.to_bits()), (0x7ed6_c334_fce4_5713, 0x7ed7_ee09_c1a7_d843));
    let tiny = limits(25_000).interval(f64::from_bits(3)).unwrap().endpoints();
    assert_eq!((tiny.0.to_bits(), tiny.1.to_bits()), (2, 4));
    for extreme in [f64::from_bits(1), f64::MAX] {
        assert_eq!(limits(25_000).interval(extreme), None);
        assert_eq!(limits(0).interval(extreme).unwrap().endpoints(), (extreme, extreme));
    }

    for ohms in 1..=200_u32 {
        for ppm in [1, 7, 333, 25_000, 50_000, 123_457, 500_000, 999_999] {
            let (lower, upper) = limits(ppm).interval(f64::from(ohms)).unwrap().endpoints();
            let numerator = u128::from(ohms) * 1_000_000;
            // lower <= ohms / (1 + r) and upper >= ohms / (1 - r), exactly.
            assert!(exact_scaled_cmp(lower, u128::from(1_000_000 + ppm), numerator).is_le(), "{ohms} {ppm} {lower}");
            assert!(exact_scaled_cmp(upper, u128::from(1_000_000 - ppm), numerator).is_ge(), "{ohms} {ppm} {upper}");
            // Outward rounding widens each endpoint by only a few units in the last place.
            // The reference divides by the exact integer denominators: `1 - r` in f64 loses digits near 100%.
            let scaled = f64::from(ohms) * 1_000_000.;
            let (near_lower, near_upper) = (scaled / f64::from(1_000_000 + ppm), scaled / f64::from(1_000_000 - ppm));
            assert!((lower - near_lower).abs() <= near_lower * 1e-14 && (upper - near_upper).abs() <= near_upper * 1e-14, "{ohms} {ppm}");
        }
    }
}
