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
use std::sync::Arc;

struct StackFixture {
    session: Session,
    board: Uuid,
    top: Uuid,
    bottom: Uuid,
    gap: Uuid,
}

/// Build a 2-layer board with initialized stackup through shared engine commands.
fn base_stack_fixture() -> StackFixture {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Impedance fixture","create_board":true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":session.revision()})).unwrap();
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

    let before_snapshot = fixture.session.snapshot().unwrap();
    let before_revision = fixture.session.revision();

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

    assert_eq!(fixture.session.revision(), before_revision);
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
        let in_range = width * 2 >= inputs.dielectric_thickness_nm && width <= inputs.dielectric_thickness_nm * 5;
        if !in_range {
            return ImpedanceResult {
                status: CalculationStatus::Unsupported,
                trust: ResultTrust::TargetOnly,
                unverified: true,
                label: UNVERIFIED_LABEL.to_owned(),
                topology: inputs.topology,
                mode: inputs.mode,
                model: self.name().to_owned(),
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
        model: None,
    };
    let ok = calculate_impedance(setup, &in_range_req, &StubRangeSolver).unwrap();
    assert_eq!(ok.status, CalculationStatus::Ok);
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
