//! Outer-layer microstrip through `pcb.calculate_impedance`, compared with `pcb.estimate_impedance`.
use super::*;

/// Two layers, 35 um copper on 200 um of Dk 4.2, with a mask on each side.
fn board() -> (Session, Vec<Uuid>) {
    let mut session = complete_stack(2);
    let mut setup = serde_json::to_value(session.project().unwrap().board_setup().unwrap()).unwrap();
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(200_000);
    apply_setup(&mut session, setup);
    let layers = copper_layers(session.project().unwrap().board_setup().unwrap());
    (session, layers)
}

fn calculate(session: &mut Session, request: &ImpedanceRequest) -> Value {
    session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(request).unwrap()).unwrap()["impedance"].clone()
}

/// Forward and inverse requests on both outer layers give the figures of the estimate command at
/// the same width, and the same model description.
#[test]
fn surface_microstrip_matches_the_estimate_command() {
    let (mut session, layers) = board();
    let front = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    let back = ImpedanceRequest { uncoated: true, ..forward_request(layers[1], vec![layers[0]], Topology::SurfaceMicrostrip) };
    for (request, side) in [(front, json!({"side": "front"})), (back, json!({"side": "back", "cover": "none"}))] {
        for target in [None, Some(50_000)] {
            let mut request = request.clone();
            if target.is_some() {
                request = ImpedanceRequest { mode: CalculationMode::InverseWidth, width_nm: None, target_z0_milliohm: target, ..request };
            }
            let calculated = calculate(&mut session, &request);
            assert_eq!(calculated["status"], "estimated", "{calculated}");
            assert_eq!(calculated["method"]["validity"]["in_range"], true);
            assert_eq!(calculated["method"]["cover_rule"], LAMINATE_TO_COVER_RULE);
            let mut params = side.clone();
            params["width_nm"] = calculated["estimate"]["width_nm"].clone();
            let estimated = session.execute(ESTIMATE_IMPEDANCE, &params).unwrap()["impedance"].clone();
            assert_eq!(estimated["status"], "estimated", "{estimated}");
            for key in ["z0_ohms", "effective_dk", "delay_ps_per_mm"] {
                assert_eq!(calculated["estimate"][key], estimated["estimate"][key], "{key}");
            }
            for key in ["name", "formula", "sources", "scope", "sampled_deviation", "assumptions"] {
                assert_eq!(calculated["method"][key], estimated["method"][key], "{key}");
            }
            if target.is_some() {
                assert!((calculated["estimate"]["z0_ohms"].as_f64().unwrap() - 50.).abs() <= 0.05, "{calculated}");
            }
        }
    }
}

/// The scope's width edges are inclusive. Outside any axis, and for a target no width in the scope
/// reaches, there is no number; the reasons are the estimate command's.
#[test]
fn surface_microstrip_refuses_sections_outside_the_estimate_scope() {
    let (mut session, layers) = board();
    let request = forward_request(layers[0], vec![layers[1]], Topology::SurfaceMicrostrip);
    for (width, supported) in [(199_999, false), (200_000, true), (600_000, true), (600_001, false)] {
        let reply = calculate(&mut session, &ImpedanceRequest { width_nm: Some(width), ..request.clone() });
        assert_eq!(reply["status"], if supported { "estimated" } else { "unsupported" }, "{width}: {reply}");
        assert_eq!(reply["method"]["validity"]["in_range"], supported);
        assert_eq!(reply.get("estimate").is_some(), supported);
    }
    let thick_cover = ImpedanceRequest { width_nm: Some(700_000), cover_height_nm: Some(60_000), ..request.clone() };
    let reply = calculate(&mut session, &thick_cover);
    let params = json!({"side": "front", "width_nm": 700_000, "cover": {"thickness_nm": 60_000, "dk_millionths": 3_800_000}});
    let reasons = session.execute(ESTIMATE_IMPEDANCE, &params).unwrap()["impedance"]["reasons"].clone();
    let reasons: Vec<_> = reasons.as_array().unwrap().iter().map(|reason| reason.as_str().unwrap()).collect();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert_eq!(reply["reasons"], json!([reasons.join("; ")]));

    let inverse = ImpedanceRequest { mode: CalculationMode::InverseWidth, width_nm: None, ..request };
    for (target, cover_height_nm, reason) in [(20_000, None, "outside"), (200_000, None, "outside"), (50_000, Some(60_000), "c/h")] {
        let reply = calculate(&mut session, &ImpedanceRequest { target_z0_milliohm: Some(target), cover_height_nm, ..inverse.clone() });
        assert_eq!(reply["status"], "unsupported", "{target}: {reply}");
        assert_eq!(reply["method"]["validity"]["in_range"], false);
        assert!(reply["reasons"][0].as_str().unwrap().contains(reason), "{reply}");
        assert!(reply.get("estimate").is_none());
    }
}

/// A confirmed section needs no board stackup, and on a few nanometres of dielectric a target can
/// fall between two whole-nanometre widths.
#[test]
fn surface_microstrip_reports_a_target_between_whole_nanometres() {
    let section = CrossSection {
        topology: Topology::SurfaceMicrostrip,
        signal_copper_thickness_nm: 1,
        dk_millionths: 4_200_000,
        reference_spans: vec![CrossSectionSpan { side: ReferenceSide::Back, dielectric_thickness_nm: 5 }],
        cover: Some(CoverState::Uncoated),
    };
    let trial = |mode, width_nm, target_z0_milliohm| Trial { mode, width_nm, gap_nm: None, target_z0_milliohm, target_zdiff_milliohm: None };
    let solver = SurfaceMicrostrip::default();
    let at = |width| {
        let result = calculate_cross_section(&section, &trial(CalculationMode::Forward, Some(width), None), &solver).unwrap();
        result.estimate.unwrap().z0_ohms.unwrap()
    };
    let between = ((at(7) + at(8)) * 500.).round() as u64;
    let missed = calculate_cross_section(&section, &trial(CalculationMode::InverseWidth, None, Some(between)), &solver).unwrap();
    assert_eq!((missed.status, missed.method.validity.in_range), (CalculationStatus::Unsupported, Some(true)));
    assert!(missed.estimate.is_none() && missed.reasons[0].contains("0.1%"), "{missed:?}");
}
