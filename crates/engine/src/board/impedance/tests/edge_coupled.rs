//! Edge-coupled stripline acceptance cases through the shared, read-only calculation command.

use super::*;
use crate::board::impedance::edge_coupled::coupled_stripline;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Build an original synthetic 4-layer stack with explicit copper thickness, dielectric heights and a pinned Dk.
fn stack(front: i64, back: i64, thickness: i64, dk: u32) -> TestResult<(Session, ImpedanceRequest)> {
    let mut session = initialized_stack(4);
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing synthetic stack")?;
    let layers = copper_layers(setup);
    let [front_ref, signal, back_ref, _] = layers.as_slice() else {
        return Err("expected four copper layers".into());
    };
    let material = material_with_reports("Coupled stripline fixture", vec![dielectric_report(Some(dk), None, Some(1_000_000_000))]);
    let reference = material.reference();
    let mut value = serde_json::to_value(setup)?;
    value["materials"] = json!([material]);
    value["stackup"]["strata"][2]["thickness_nm"] = json!(thickness);
    for (index, height) in [(1, front), (3, back)] {
        value["stackup"]["strata"][index]["thickness_nm"] = json!(height);
        value["stackup"]["strata"][index]["construction"] = json!(Construction::Core { material: Some(reference), glass_construction: None });
    }
    apply_setup(&mut session, value);
    Ok((session, forward_request(*signal, vec![*back_ref, *front_ref], Topology::EdgeCoupledStripline)))
}

struct SessionState {
    inspect: serde_json::Value,
    snapshot: Arc<crate::Project>,
    revision: u64,
    history_root_revision: u64,
    undo: Vec<crate::HistoryEntry>,
    redo: Vec<crate::HistoryEntry>,
}

/// Populate both Undo and Redo without changing the active stack, then snapshot all session state.
fn capture_with_redo(session: &mut Session) -> TestResult<SessionState> {
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing board setup")?;
    let mut changed = serde_json::to_value(setup)?;
    let height = changed["stackup"]["strata"][1]["thickness_nm"].as_i64().ok_or("missing dielectric thickness")?;
    changed["stackup"]["strata"][1]["thickness_nm"] = json!(height + 1);
    apply_setup(session, changed);
    session.apply("edit.undo", &serde_json::Value::Null)?;
    assert!(!session.undo.is_empty() && !session.redo.is_empty());
    Ok(SessionState {
        inspect: session.inspect(),
        snapshot: session.snapshot().ok_or("missing initial snapshot")?,
        revision: session.revision(),
        history_root_revision: session.history_root_revision(),
        undo: session.undo.clone(),
        redo: session.redo.clone(),
    })
}

/// Assert that read-only commands kept the exact snapshot allocation, revision and Undo/Redo entries.
fn assert_state_unchanged(session: &Session, before: &SessionState) -> TestResult {
    assert_eq!(session.inspect(), before.inspect);
    assert_eq!((session.revision(), session.history_root_revision()), (before.revision, before.history_root_revision));
    assert!(Arc::ptr_eq(&before.snapshot, &session.snapshot().ok_or("missing final snapshot")?));
    assert_eq!((session.undo.len(), session.redo.len()), (before.undo.len(), before.redo.len()));
    assert!(session.undo.iter().zip(&before.undo).all(|(after, expected)| after.same_entry(expected)));
    assert!(session.redo.iter().zip(&before.redo).all(|(after, expected)| after.same_entry(expected)));
    Ok(())
}

/// Execute the production command, asserting that estimates and refusals leave session state unchanged.
fn query(session: &mut Session, request: &ImpedanceRequest) -> TestResult<ImpedanceResult> {
    let inspect = session.inspect();
    let snapshot = session.snapshot().ok_or("missing snapshot before calculation")?;
    let (revision, history_root) = (session.revision(), session.history_root_revision());
    let undo = session.undo.clone();
    let redo = session.redo.clone();
    let reply = session.execute(CALCULATE_IMPEDANCE, &serde_json::to_value(request)?)?;
    assert_eq!(session.inspect(), inspect);
    assert_eq!((session.revision(), session.history_root_revision()), (revision, history_root));
    assert_eq!((session.undo.len(), session.redo.len()), (undo.len(), redo.len()));
    assert!(session.undo.iter().zip(&undo).all(|(after, expected)| after.same_entry(expected)));
    assert!(session.redo.iter().zip(&redo).all(|(after, expected)| after.same_entry(expected)));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().ok_or("missing snapshot after calculation")?));
    Ok(serde_json::from_value(reply["impedance"].clone())?)
}

/// Refusals return no numeric estimate and distinguish validity-range misses from quantization misses.
fn assert_no_estimate(result: &ImpedanceResult, in_range: bool) {
    assert_eq!(result.status, CalculationStatus::Unsupported, "{result:?}");
    assert!(result.method.validity.checked && result.unverified && !result.reasons.is_empty());
    assert_eq!(result.method.validity.in_range, Some(in_range));
    assert!(result.estimate.is_none());
}

/// Check both modal values against an independent 65-digit evaluation, not a field-solver claim.
#[test]
fn coupled_stripline_modes_match_independent_reference() -> TestResult {
    let mut cases = 0;
    for line in include_str!("fixtures/coupled_reference.csv").lines().skip(1) {
        let fields: Vec<_> = line.split(',').collect();
        let ["stripline", h, t, dk, w, s, even, odd] = fields.as_slice() else {
            return Err(format!("bad coupled stripline reference row: {line}").into());
        };
        let (h, t, dk, w, s, want_even, want_odd): (i64, i64, u32, i64, i64, f64, f64) =
            (h.parse()?, t.parse()?, dk.parse()?, w.parse()?, s.parse()?, even.parse()?, odd.parse()?);
        let (got_even, got_odd) = if t == 0 {
            // Real board queries require positive copper thickness; verify Cohn's exact t = 0
            // analytical conformal limit directly.
            let b = (2 * h) as f64;
            coupled_stripline(w as f64 / b, s as f64 / b, 0.0, f64::from(dk) / 1e6)
        } else {
            let (mut session, mut request) = stack(h, h, t, dk)?;
            let before = capture_with_redo(&mut session)?;
            request.width_nm = Some(w);
            request.gap_nm = Some(s);
            request.model = Some("caller preference".into());
            let result = query(&mut session, &request)?;
            assert_state_unchanged(&session, &before)?;
            assert_eq!(result.status, CalculationStatus::Estimated, "{line}: {result:?}");
            assert_eq!(result.label, UNVERIFIED_LABEL);
            assert!(result.unverified && result.reasons.is_empty());
            assert_eq!(result.requested_model.as_deref(), Some("caller preference"));
            assert_eq!(result.method.name, "cohn-coupled-stripline");
            assert_eq!(result.method.topology, Some(Topology::EdgeCoupledStripline));
            assert!(result.method.formula.as_deref().is_some_and(|formula| formula.contains("Cohn (1955)")));
            assert_eq!(result.method.supported_structures, [Topology::EdgeCoupledStripline]);
            assert_eq!(result.method.cover_rule, "not applicable: buried");
            assert!(result.inputs.cover.is_none() && result.method.error_limits.is_none());
            assert!(!result.method.assumptions.is_empty() && !result.method.not_checked.is_empty());
            let accuracy = result.method.accuracy.as_ref().ok_or("missing accuracy provenance")?;
            assert!(accuracy.source.contains("1955"));
            assert!(result.method.validity.checked && result.method.validity.in_range == Some(true));
            let estimate = result.estimate.as_ref().ok_or("missing estimate")?;
            assert_eq!(estimate.z0_ohms, None);
            assert_eq!(estimate.width_nm, Some(w));
            assert_eq!(estimate.gap_nm, Some(s));
            let got_even = estimate.even_ohms.ok_or("missing even mode")?;
            let got_odd = estimate.odd_ohms.ok_or("missing odd mode")?;
            let got_diff = estimate.zdiff_ohms.ok_or("missing differential impedance")?;
            assert!((got_diff / (2.0 * got_odd) - 1.0).abs() < 1e-14);
            (got_even, got_odd)
        };
        for (got, want) in [(got_even, want_even), (got_odd, want_odd)] {
            assert!((got / want - 1.0).abs() < 1e-9, "{line}: got {got}, wanted {want}");
        }
        cases += 1;
    }
    assert_eq!(cases, 6);
    Ok(())
}

/// Coupled stripline modes bracket single-ended stripline Z0 and converge toward it as gap grows,
/// and distinct inner layers in one multi-layer stackup support differing per-layer widths and gaps.
#[test]
fn coupled_stripline_brackets_single_ended_and_supports_per_layer_settings() -> TestResult {
    let mut session = initialized_stack(6);
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing 6-layer stack")?;
    let layers = copper_layers(setup);
    let [l1, l2, l3, l4, l5, _l6] = layers.as_slice() else {
        return Err("expected six copper layers".into());
    };
    let material = material_with_reports("Six-layer FR-4", vec![dielectric_report(Some(4_200_000), None, Some(1_000_000_000))]);
    let pinned = material.reference();
    let mut value = serde_json::to_value(setup)?;
    value["materials"] = json!([material]);
    // Layer 2 (stratum 2): 17.5 um copper centred between 150 um dielectrics (strata 1 & 3).
    // Layer 4 (stratum 6): 35 um copper centred between 200 um dielectrics (strata 5 & 7).
    value["stackup"]["strata"][2]["thickness_nm"] = json!(17_500);
    value["stackup"]["strata"][6]["thickness_nm"] = json!(35_000);
    for (idx, height) in [(1, 150_000), (3, 150_000), (5, 200_000), (7, 200_000), (9, 150_000)] {
        value["stackup"]["strata"][idx]["thickness_nm"] = json!(height);
        value["stackup"]["strata"][idx]["construction"] = json!(Construction::Core { material: Some(pinned), glass_construction: None });
    }
    apply_setup(&mut session, value);
    let before = capture_with_redo(&mut session)?;

    let mut per_layer_zdiff = Vec::new();
    let layer_2 = (*l2, vec![*l1, *l3], 150_000, [100_000, 200_000, 500_000]);
    let layer_4 = (*l4, vec![*l3, *l5], 250_000, [180_000, 300_000, 700_000]);
    for (signal, refs, width, gaps) in [layer_2, layer_4] {
        let mut single = forward_request(signal, refs.clone(), Topology::SymmetricStripline);
        single.width_nm = Some(width);
        let z0 = query(&mut session, &single)?.estimate.ok_or("missing single-ended estimate")?.z0_ohms.ok_or("missing z0_ohms")?;

        let mut coupled = forward_request(signal, refs, Topology::EdgeCoupledStripline);
        coupled.width_nm = Some(width);
        let mut prev_even = f64::INFINITY;
        let mut prev_odd = 0.0;
        for gap in gaps {
            coupled.gap_nm = Some(gap);
            let res = query(&mut session, &coupled)?;
            assert_eq!(res.status, CalculationStatus::Estimated);
            let est = res.estimate.ok_or("missing coupled estimate")?;
            let (even, odd, zdiff) =
                (est.even_ohms.ok_or("missing even")?, est.odd_ohms.ok_or("missing odd")?, est.zdiff_ohms.ok_or("missing zdiff")?);
            assert!(even > z0 && z0 > odd, "width={width} gap={gap}: even={even} z0={z0} odd={odd}");
            assert!(even < prev_even && odd > prev_odd);
            assert!((zdiff / (2.0 * odd) - 1.0).abs() < 1e-14);
            prev_even = even;
            prev_odd = odd;
        }
        // Largest gap approaches the uncoupled single-ended impedance.
        assert!((prev_even / z0 - 1.0).abs() < 0.03);
        assert!((prev_odd / z0 - 1.0).abs() < 0.03);
        per_layer_zdiff.push(2.0 * prev_odd);
    }
    assert_ne!(per_layer_zdiff[0], per_layer_zdiff[1]);
    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// Forward differential impedance increases strictly with gap; inverse gap ignores initial gap,
/// round-trips within 0.1%, and confirmed cross-sections reuse cleanly without the stackup.
#[test]
fn coupled_stripline_fixed_width_inverse_gap_round_trips_and_reuses_cross_section() -> TestResult {
    let (mut session, mut request) = stack(200_000, 200_000, 5_000, 4_300_000)?;
    let before = capture_with_redo(&mut session)?;
    let width = 200_000;
    request.width_nm = Some(width);
    let mut previous = 0.0;
    let mut confirmed_section = None;
    for gap in [100_000, 140_000, 200_000, 340_000] {
        request.gap_nm = Some(gap);
        let forward_res = query(&mut session, &request)?;
        assert_eq!(forward_res.status, CalculationStatus::Estimated);
        confirmed_section = forward_res.cross_section.clone();
        let forward = forward_res.estimate.ok_or("missing estimate")?.zdiff_ohms.ok_or("missing zdiff")?;
        assert!(forward > previous);
        previous = forward;
        let target = (forward * 1000.0).round() as u64;

        let inverse = ImpedanceRequest {
            mode: CalculationMode::InverseGap,
            gap_nm: Some(1), // A caller's initial gap is not a search bound.
            target_zdiff_milliohm: Some(target),
            ..request.clone()
        };
        let solved = query(&mut session, &inverse)?;
        assert_eq!(solved.status, CalculationStatus::Estimated);
        assert_eq!(solved.trial.target_zdiff_milliohm, Some(target));
        let est = solved.estimate.ok_or("missing inverse estimate")?;
        assert_eq!(est.width_nm, Some(width));
        let solved_gap = est.gap_nm.ok_or("missing solved gap")?;
        let solved_z = est.zdiff_ohms.ok_or("missing solved zdiff")?;
        assert!((solved_z / (target as f64 / 1000.0) - 1.0).abs() <= 0.001);
        request.gap_nm = Some(solved_gap);
        assert_eq!(query(&mut session, &request)?.estimate.ok_or("missing re-eval")?.zdiff_ohms, Some(solved_z));
    }

    // Reuse the returned cross_section with a fresh inverse_gap trial (no stackup lookup).
    let section = confirmed_section.ok_or("missing cross_section")?;
    let trial = Trial {
        mode: CalculationMode::InverseGap,
        width_nm: Some(200_000),
        gap_nm: None,
        target_z0_milliohm: None,
        target_zdiff_milliohm: Some(80_000),
    };
    let direct = calculate_cross_section(&section, &trial, &EdgeCoupledStripline)?;
    assert_eq!(direct.status, CalculationStatus::Estimated);
    assert_eq!(direct.section_source, SectionSource::Request);
    let est = direct.estimate.ok_or("missing cross_section estimate")?;
    assert!((est.zdiff_ohms.ok_or("missing zdiff")? - 80.0).abs() <= 0.08);
    assert_state_unchanged(&session, &before)?;
    Ok(())
}

/// Public integer milliohms name both endpoints; one milliohm beyond either is out of range,
/// while a whole-nanometre quantization miss stays in range with no estimate.
#[test]
fn coupled_stripline_inverse_gap_endpoints_and_quantization_refusals() -> TestResult {
    let (mut session, mut request) = stack(200_000, 200_000, 5_000, 4_300_000)?;
    let before = capture_with_redo(&mut session)?;
    request.width_nm = Some(200_000);
    for (gap, outward) in [(25_000, -1_i64), (810_000, 1_i64)] {
        request.gap_nm = Some(gap);
        let forward = query(&mut session, &request)?;
        let impedance = forward.estimate.ok_or("missing forward endpoint")?.zdiff_ohms.ok_or("missing zdiff")?;
        let target = (impedance * 1000.0).round() as i64;
        if gap == 25_000 {
            assert_eq!(target, 59_013);
            assert!(target as f64 / 1000.0 < impedance, "regression must straddle the raw bracket");
        }
        let mut inverse =
            ImpedanceRequest { mode: CalculationMode::InverseGap, gap_nm: None, target_zdiff_milliohm: Some(target as u64), ..request.clone() };
        let solved = query(&mut session, &inverse)?;
        assert_eq!(solved.status, CalculationStatus::Estimated);
        let est = solved.estimate.ok_or("missing endpoint estimate")?;
        assert_eq!(est.width_nm, Some(200_000));
        assert_eq!(est.gap_nm, Some(gap));
        assert_eq!(est.zdiff_ohms, Some(impedance));

        inverse.target_zdiff_milliohm = Some((target + outward) as u64);
        let refused = query(&mut session, &inverse)?;
        assert_no_estimate(&refused, false);
        assert!(refused.reasons.iter().any(|reason| reason.contains("outside the achievable gap interval")));
    }

    // Extreme u64 targets above 2^53 stay refused cleanly.
    let huge = ImpedanceRequest { mode: CalculationMode::InverseGap, gap_nm: None, target_zdiff_milliohm: Some((1_u64 << 53) + 1), ..request };
    assert_no_estimate(&query(&mut session, &huge)?, false);
    assert_state_unchanged(&session, &before)?;

    // Whole-nanometre quantization miss (> 0.1% between adjacent integer gaps) is in range with no estimate.
    let (mut tiny_session, mut tiny_req) = stack(20, 20, 2, 4_200_000)?;
    let tiny_before = capture_with_redo(&mut tiny_session)?;
    tiny_req.width_nm = Some(15);
    tiny_req.gap_nm = Some(10);
    let za = query(&mut tiny_session, &tiny_req)?.estimate.ok_or("missing za")?.zdiff_ohms.ok_or("missing za zdiff")?;
    tiny_req.gap_nm = Some(11);
    let zb = query(&mut tiny_session, &tiny_req)?.estimate.ok_or("missing zb")?.zdiff_ohms.ok_or("missing zb zdiff")?;
    let mid_req = ImpedanceRequest {
        mode: CalculationMode::InverseGap,
        gap_nm: None,
        target_zdiff_milliohm: Some(((za + zb) * 500.0).round() as u64),
        ..tiny_req
    };
    let missed = query(&mut tiny_session, &mid_req)?;
    assert_no_estimate(&missed, true);
    assert!(missed.reasons.iter().any(|reason| reason.contains("0.1%")));
    assert_state_unchanged(&tiny_session, &tiny_before)?;
    Ok(())
}

/// Check exact model envelope boundaries (W/B, S/B, S=5T, T/B, Dk) and refuse the first unit outside.
#[test]
fn coupled_stripline_envelope_boundaries_refuse_first_nanometre_outside() -> TestResult {
    // h = 200_000, t = 10_000 -> B = 410_000; W in [143_500, 615_000], S in [max(20_500, 50_000)=50_000, 820_000].
    let (mut session, mut request) = stack(200_000, 200_000, 10_000, 4_300_000)?;
    let before = capture_with_redo(&mut session)?;
    for (width, gap, ok) in [
        (143_500, 50_000, true),
        (143_499, 50_000, false),
        (615_000, 50_000, true),
        (615_001, 50_000, false),
        (200_000, 50_000, true),
        (200_000, 49_999, false),
        (200_000, 820_000, true),
        (200_000, 820_001, false),
    ] {
        request.width_nm = Some(width);
        request.gap_nm = Some(gap);
        let reply = query(&mut session, &request)?;
        if ok {
            assert_eq!(reply.status, CalculationStatus::Estimated, "w={width} s={gap}: {reply:?}");
            assert_eq!(reply.method.validity.in_range, Some(true));
        } else {
            assert_no_estimate(&reply, false);
        }
        assert_state_unchanged(&session, &before)?;
    }

    // S/B = 0.05 lower bound when 5T < 0.05B: h = 200_000, t = 2_000 -> B = 402_000, min_gap = 20_100.
    let (mut thin_session, mut thin_req) = stack(200_000, 200_000, 2_000, 4_300_000)?;
    thin_req.width_nm = Some(200_000);
    thin_req.gap_nm = Some(20_100);
    assert_eq!(query(&mut thin_session, &thin_req)?.status, CalculationStatus::Estimated);
    thin_req.gap_nm = Some(20_099);
    assert_no_estimate(&query(&mut thin_session, &thin_req)?, false);

    // T/B = 0.15 boundary: h = 85_000, t = 30_000 -> B = 200_000 (T/B = 0.15 exact), vs t = 30_001.
    let (mut thick_ok, mut thick_req) = stack(85_000, 85_000, 30_000, 18_000_000)?;
    thick_req.width_nm = Some(100_000);
    thick_req.gap_nm = Some(150_000);
    assert_eq!(query(&mut thick_ok, &thick_req)?.status, CalculationStatus::Estimated);
    for (t, dk) in [(30_001, 18_000_000), (30_000, 18_000_001)] {
        let (mut bad_session, mut bad_req) = stack(85_000, 85_000, t, dk)?;
        bad_req.width_nm = Some(100_000);
        bad_req.gap_nm = Some(150_000);
        assert_no_estimate(&query(&mut bad_session, &bad_req)?, false);
    }
    Ok(())
}

/// Refuse unsupported inverse_width, offset coupled stripline, missing dielectric data,
/// invalid references, and edge-coupled microstrip (unsupported until #1235 follow-up lands).
#[test]
fn refuses_inverse_width_offset_stripline_missing_dk_invalid_refs_and_coupled_microstrip() -> TestResult {
    // 1. InverseWidth on EdgeCoupledStripline is unsupported with checked=false, in_range=None.
    let (mut session, request) = stack(200_000, 200_000, 10_000, 4_300_000)?;
    let before = capture_with_redo(&mut session)?;
    let inv_width = ImpedanceRequest {
        mode: CalculationMode::InverseWidth,
        width_nm: None,
        gap_nm: Some(150_000),
        target_zdiff_milliohm: Some(100_000),
        ..request.clone()
    };
    let refused = query(&mut session, &inv_width)?;
    assert_eq!(refused.status, CalculationStatus::Unsupported);
    assert!(!refused.method.validity.checked && refused.method.validity.in_range.is_none());
    assert!(refused.reasons.iter().any(|reason| reason.contains("not inverse_width")));
    assert!(refused.estimate.is_none());
    assert_state_unchanged(&session, &before)?;

    // 2. Offset edge-coupled stripline (unequal dielectric heights) is refused out of range.
    let (mut offset_session, offset_req) = stack(200_000, 210_000, 5_000, 4_300_000)?;
    let offset_reply = query(&mut offset_session, &offset_req)?;
    assert_no_estimate(&offset_reply, false);
    assert!(offset_reply.reasons.iter().any(|reason| reason.contains("equal adjacent dielectric heights")));

    // 3. Missing dielectric data returns MissingInput with no estimate.
    let mut uncharacterized = initialized_stack(4);
    let layers = copper_layers(uncharacterized.project().and_then(|p| p.board_setup()).ok_or("missing setup")?);
    let missing_req = forward_request(layers[1], vec![layers[0], layers[2]], Topology::EdgeCoupledStripline);
    let missing = query(&mut uncharacterized, &missing_req)?;
    assert_eq!(missing.status, CalculationStatus::MissingInput);
    assert!(missing.estimate.is_none() && !missing.missing_inputs.is_empty());

    // 4. Invalid (non-bracketing) references return Unsupported with no estimate.
    let session_layers = copper_layers(session.project().and_then(|p| p.board_setup()).ok_or("missing setup")?);
    let invalid_refs = ImpedanceRequest { reference_layers: vec![session_layers[2], session_layers[3]], ..request };
    let invalid = query(&mut session, &invalid_refs)?;
    assert_eq!(invalid.status, CalculationStatus::Unsupported);
    assert!(invalid.estimate.is_none() && invalid.cross_section.is_none());

    // 5. Edge-coupled microstrip remains unsupported until follow-up work builds on #1235.
    let mut outer_session = complete_stack(2);
    let outer_layers = copper_layers(outer_session.project().and_then(|p| p.board_setup()).ok_or("missing setup")?);
    let microstrip_req = forward_request(outer_layers[0], vec![outer_layers[1]], Topology::EdgeCoupledMicrostrip);
    let microstrip_reply = query(&mut outer_session, &microstrip_req)?;
    assert_eq!(microstrip_reply.status, CalculationStatus::Unsupported);
    assert_eq!(microstrip_reply.method.name, UNREGISTERED_METHOD);
    assert!(microstrip_reply.estimate.is_none());
    assert!(microstrip_reply.reasons.iter().any(|reason| reason.contains("edge_coupled_microstrip")));
    Ok(())
}
