//! Tests for the pure impedance calculation interface, explicit Dk selection and provenance.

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
    assert_eq!(imp["status"], "unresolved");
    assert_eq!(imp["unverified"], true);
    assert_eq!(imp["label"], UNVERIFIED_LABEL);
    assert!(imp.get("z0_ohm").is_none());
    assert!(imp.get("zdiff_ohm").is_none());
    assert!(imp.get("width_nm").is_none());
    assert!(imp.get("gap_nm").is_none());
    assert!(imp["inputs"].get("dk_millionths").is_none());
    assert_eq!(imp["unresolved"][0]["kind"], "missing_dielectric_report");
    assert_eq!(imp["unresolved"][0]["stratum_id"], json!(fixture.gap));
    assert_eq!(imp["unresolved"][0]["material"], json!(mat_ref));

    // A Df-only report (no Dk) must also return unresolved with no number.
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
    assert_eq!(imp_df["status"], "unresolved");
    assert!(imp_df.get("z0_ohm").is_none());
    assert_eq!(imp_df["unresolved"][0]["kind"], "missing_dk_value");
    assert_eq!(imp_df["unresolved"][0]["material"], json!(df_ref));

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
    assert_eq!(unselected["impedance"]["unresolved"][0]["kind"], "missing_dk_value");
    assert!(unselected["impedance"].get("z0_ohm").is_none());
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
    assert_eq!(imp["status"], "unresolved");
    assert!(imp.get("z0_ohm").is_none());
    let kinds: Vec<&str> = imp["unresolved"].as_array().unwrap().iter().map(|entry| entry["kind"].as_str().unwrap()).collect();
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
    assert_eq!(ambiguous["impedance"]["status"], "unresolved");
    assert_eq!(ambiguous["impedance"]["unresolved"][0]["kind"], "ambiguous_dielectric_report");
    assert!(ambiguous["impedance"].get("z0_ohm").is_none());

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
    assert!(imp.get("z0_ohm").is_none());
    assert_eq!(imp["inputs"]["dk_millionths"], 4_050_000);
    assert_eq!(imp["inputs"]["dielectric_gaps"][0]["frequency_hz"], 10_000_000_000u64);
    assert_eq!(imp["inputs"]["dielectric_gaps"][0]["material_refs"], json!([mat_ref]));
}

struct StubRangeSolver;

impl ImpedanceSolver for StubRangeSolver {
    fn name(&self) -> &'static str {
        "stub-microstrip (test only)"
    }

    fn validity_range(&self) -> ValidityRange {
        ValidityRange { description: "0.5 <= w/h <= 5.0".to_owned(), checked: true, in_range: None }
    }

    fn accuracy_claim(&self) -> Option<AccuracyClaim> {
        Some(AccuracyClaim { statement: "synthetic test stub only".to_owned(), source: "unit test fixture".to_owned(), page: Some("n/a".to_owned()) })
    }

    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult {
        let width = inputs.width_nm.unwrap_or(0);
        let height = inputs.reference_spans.first().map_or(0, |span| span.dielectric_thickness_nm);
        let in_range = height > 0 && width * 2 >= height && width <= height * 5;
        if !in_range {
            return ImpedanceResult {
                status: CalculationStatus::Unsupported,
                trust: ResultTrust::TargetOnly,
                unverified: true,
                label: UNVERIFIED_LABEL.to_owned(),
                topology: inputs.topology,
                mode: inputs.mode,
                model: self.name().to_owned(),
                requested_model: None,
                range: ValidityRange { description: "0.5 <= w/h <= 5.0".to_owned(), checked: true, in_range: Some(false) },
                accuracy_stated: self.accuracy_claim(),
                z0_ohm: None,
                zdiff_ohm: None,
                width_nm: None,
                gap_nm: None,
                inputs: inputs.provenance.clone(),
                unresolved: Vec::new(),
                unsupported_reason: Some("w/h outside model validity range 0.5..=5.0".to_owned()),
            };
        }
        ImpedanceResult {
            status: CalculationStatus::Ok,
            trust: ResultTrust::Estimated,
            unverified: true,
            label: UNVERIFIED_LABEL.to_owned(),
            topology: inputs.topology,
            mode: inputs.mode,
            model: self.name().to_owned(),
            requested_model: None,
            range: ValidityRange { description: "0.5 <= w/h <= 5.0".to_owned(), checked: true, in_range: Some(true) },
            accuracy_stated: self.accuracy_claim(),
            z0_ohm: Some(50.0),
            zdiff_ohm: None,
            width_nm: inputs.width_nm,
            gap_nm: None,
            inputs: inputs.provenance.clone(),
            unresolved: Vec::new(),
            unsupported_reason: None,
        }
    }
}

/// Pluggable solver implementations receive resolved stack inputs, carry full provenance and
/// disclaimers on `ok`, and return `unsupported` with no number when out of range.
#[test]
fn pluggable_solver_interface_supports_ok_and_out_of_range_unsupported() {
    let mut fixture = base_stack_fixture();
    let mat = material_with_reports("FR4-Single", vec![dielectric_report(Some(4_200_000), Some(15_000), Some(1_000_000_000))]);
    let mat_ref = mat.reference();
    let mut setup_json = serde_json::to_value(fixture.session.project().unwrap().board_setup().unwrap()).unwrap();
    setup_json["materials"] = json!([mat]);
    setup_json["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    setup_json["stackup"]["strata"][1]["thickness_nm"] = json!(200_000);
    setup_json["stackup"]["strata"][1]["construction"] = json!(Construction::Core { material: Some(mat_ref), glass_construction: None });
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
    };
    let ok = calculate_impedance(setup, &in_range_req, &StubRangeSolver).unwrap();
    assert_eq!(ok.status, CalculationStatus::Ok);
    assert_eq!(ok.model, StubRangeSolver.name());
    assert_eq!(ok.requested_model.as_deref(), Some("caller preference"));
    assert_eq!(ok.trust, ResultTrust::Estimated);
    assert!(ok.unverified);
    assert_eq!(ok.label, UNVERIFIED_LABEL);
    assert_eq!(ok.z0_ohm, Some(50.0));
    assert_eq!(ok.range.in_range, Some(true));
    assert_eq!(ok.inputs.dk_millionths, Some(4_200_000));

    let out_of_range_req = ImpedanceRequest { width_nm: Some(2_000_000), ..in_range_req };
    let unsupported = calculate_impedance(setup, &out_of_range_req, &StubRangeSolver).unwrap();
    assert_eq!(unsupported.status, CalculationStatus::Unsupported);
    assert_eq!(unsupported.z0_ohm, None);
    assert_eq!(unsupported.range.in_range, Some(false));
    assert!(unsupported.unsupported_reason.is_some());
}

/// Record exactly what the numerically capable stub sees, including any unexpected dispatch.
#[derive(Default)]
struct RecordingSolver(RefCell<Vec<Vec<ResolvedReferenceSpan>>>);

impl ImpedanceSolver for RecordingSolver {
    fn name(&self) -> &'static str {
        StubRangeSolver.name()
    }

    fn validity_range(&self) -> ValidityRange {
        StubRangeSolver.validity_range()
    }

    fn accuracy_claim(&self) -> Option<AccuracyClaim> {
        StubRangeSolver.accuracy_claim()
    }

    fn solve(&self, inputs: &ResolvedStackInputs) -> ImpedanceResult {
        self.0.borrow_mut().push(inputs.reference_spans.clone());
        StubRangeSolver.solve(inputs)
    }
}

/// Give each gap a different finished height and one pinned synthetic Dk report.
fn complete_stack(copper_layers: u64) -> Session {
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
    for (selector, status) in [(json!({"frequency_hz": 1}), "unresolved"), (json!({"report_index": 0}), "unsupported")] {
        params["selector"] = selector;
        let reply = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
        let result = &reply["impedance"];
        assert_eq!(result["status"], status);
        assert_eq!(result["model"], UnimplementedModelSolver.name());
        assert_eq!(result["requested_model"], "Hammerstad-Jensen 1980");
        assert_eq!(result["range"]["checked"], false);
        for output in ["z0_ohm", "zdiff_ohm", "width_nm", "gap_nm", "accuracy_stated"] {
            assert!(result.get(output).is_none(), "{status}: unexpected {output}");
        }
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
    ] {
        let mut invalid = params.clone();
        invalid[field] = value;
        assert!(matches!(crate::check_params(command, &invalid), Err(CommandError::InvalidParams(_))), "{invalid}");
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

    // Portable u32 selector.report_index boundary: u32::MAX yields Unresolved, u32::MAX + 1 is InvalidParams.
    let mut boundary_params = serde_json::to_value(&valid_se_inv_width).unwrap();
    boundary_params["selector"] = json!({"report_index": u32::MAX});
    let max_u32_reply = session.execute(CALCULATE_IMPEDANCE, &boundary_params).unwrap();
    assert_eq!(max_u32_reply["impedance"]["status"], "unresolved");
    assert_eq!(max_u32_reply["impedance"]["unresolved"][0]["kind"], "missing_dielectric_report");

    let overflow_selector = json!({"report_index": u64::from(u32::MAX) + 1});
    assert!(matches!(serde_json::from_value::<DielectricSelector>(overflow_selector.clone()), Err(error) if error.is_data()));
    boundary_params["selector"] = overflow_selector;
    assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &boundary_params), Err(CommandError::InvalidParams(_))));
    assert_eq!(session.inspect(), before_inspect);
    assert_eq!((session.revision(), session.history_root_revision()), (before_revision, before_root));
    assert!(Arc::ptr_eq(&before_snapshot, &session.snapshot().unwrap()));
}

/// Inner surface signals, crossed copper, non-bracketing stripline references and geometries
/// this interface cannot represent never reach the numeric solver, even with complete materials.
#[test]
fn invalid_reference_geometry_never_reaches_numeric_solver() {
    let session = complete_stack(4);
    let setup = session.project().unwrap().board_setup().unwrap();
    let layers = copper_layers(setup);
    let solver = RecordingSolver::default();
    for (topology, signal, references, reason) in [
        (Topology::SurfaceMicrostrip, 0, vec![3], UnresolvedReason::UnsupportedReferenceSpan),
        (Topology::SurfaceMicrostrip, 1, vec![0], UnresolvedReason::InvalidLayerOrder),
        (Topology::EdgeCoupledMicrostrip, 1, vec![0], UnresolvedReason::InvalidLayerOrder),
        (Topology::AsymmetricStripline, 1, vec![0, 3], UnresolvedReason::UnsupportedReferenceSpan),
        (Topology::AsymmetricStripline, 0, vec![1, 2], UnresolvedReason::InvalidLayerOrder),
        (Topology::EmbeddedMicrostrip, 1, vec![0], UnresolvedReason::UnsupportedTopologyGeometry),
        (Topology::SymmetricStripline, 1, vec![0, 2], UnresolvedReason::UnsupportedTopologyGeometry),
    ] {
        let request = forward_request(layers[signal], references.into_iter().map(|i| layers[i]).collect(), topology);
        let reply = calculate_impedance(Some(setup), &request, &solver).unwrap();
        assert_eq!(reply.status, CalculationStatus::Unresolved, "{topology:?}");
        assert_eq!(reply.z0_ohm, None);
        assert_eq!(reply.zdiff_ohm, None);
        assert!(reply.unresolved.iter().any(|entry| entry.kind == reason), "{reply:?}");
    }
    assert!(solver.0.borrow().is_empty());

    // The same stack supports surface microstrip on its back face with the adjacent reference.
    let back_surface = forward_request(layers[3], vec![layers[2]], Topology::SurfaceMicrostrip);
    let valid = calculate_impedance(Some(setup), &back_surface, &solver).unwrap();
    assert_eq!(valid.z0_ohm, Some(50.0));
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
    assert_eq!(result.status, CalculationStatus::Ok);
    assert_eq!(
        solver.0.into_inner(),
        vec![vec![
            ResolvedReferenceSpan {
                reference_layer: layers[0],
                side: ReferenceSide::Front,
                dielectric_stratum: *front_gap,
                dielectric_thickness_nm: 120_000
            },
            ResolvedReferenceSpan {
                reference_layer: layers[2],
                side: ReferenceSide::Back,
                dielectric_stratum: *back_gap,
                dielectric_thickness_nm: 200_000
            },
        ]]
    );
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
    assert_eq!(unselected.status, CalculationStatus::Unresolved);
    assert_eq!(unselected.unresolved[0].kind, UnresolvedReason::DielectricSelectorRequired);
    assert_eq!(unselected.z0_ohm, None);
    assert!(solver.0.borrow().is_empty());

    for selector in [
        DielectricSelector { report_index: Some(0), ..Default::default() },
        DielectricSelector { frequency_hz: Some(1_000_000_000), ..Default::default() },
    ] {
        request.selector = selector;
        let explicit = calculate_impedance(Some(setup), &request, &solver).unwrap();
        assert_eq!(explicit.z0_ohm, Some(50.0));
        assert_eq!(explicit.inputs.dielectric_gaps[0].report_index, Some(0));
        assert_eq!(explicit.inputs.dk_millionths, Some(4_200_000));
    }
    assert_eq!(solver.0.borrow().len(), 2);
    let mut params = serde_json::to_value(request).unwrap();
    params.as_object_mut().unwrap().remove("selector");
    let omitted = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(omitted["impedance"]["unresolved"][0]["kind"], "dielectric_selector_required");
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
    assert_eq!(reply["impedance"]["unresolved"][0]["kind"], "missing_dielectric_report");
    params["selector"]["frequency_hz"] = json!(1_000_000_000);
    let reply = session.execute(CALCULATE_IMPEDANCE, &params).unwrap();
    assert_eq!(reply["impedance"]["status"], "unsupported");
}
