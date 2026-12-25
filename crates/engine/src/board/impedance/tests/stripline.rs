use super::*;

use crate::board::impedance::stripline::centered_impedance;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Set up an inner signal and its two adjacent references using shared setup commands.
fn stack(front: i64, back: i64, thickness: i64, dk: u32, topology: Topology) -> TestResult<(Session, ImpedanceRequest)> {
    let mut session = initialized_stack(4);
    let setup = session.project().and_then(|project| project.board_setup()).ok_or("missing initialized stack")?;
    let layers = copper_layers(setup);
    let [front_ref, signal, back_ref, _] = layers.as_slice() else { return Err("expected four layers".into()) };
    let material = material_with_reports("Synthetic stripline laminate", vec![dielectric_report(Some(dk), None, None)]);
    let pinned = material.reference();
    let mut value = serde_json::to_value(setup)?;
    value["materials"] = json!([material]);
    value["stackup"]["strata"][2]["thickness_nm"] = json!(thickness);
    for (index, height) in [(1, front), (3, back)] {
        value["stackup"]["strata"][index]["thickness_nm"] = json!(height);
        value["stackup"]["strata"][index]["construction"] = json!(Construction::Core { material: Some(pinned), glass_construction: None });
    }
    apply_setup(&mut session, value);
    Ok((session, forward_request(*signal, vec![*back_ref, *front_ref], topology)))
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

/// Drive the production command, asserting that estimates and refusals leave state unchanged.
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

/// Refuse an estimate with no numeric output and distinguish range from quantization.
fn assert_no_estimate(result: &ImpedanceResult, in_range: bool) {
    assert_eq!(result.status, CalculationStatus::Unsupported, "{result:?}");
    assert!(result.method.validity.checked && result.unverified && !result.reasons.is_empty());
    assert_eq!(result.method.validity.in_range, Some(in_range));
    assert!(result.estimate.is_none());
}

/// Compare Cohn's exact thin limit against quadrature (not the production AGM), and the
/// finite-thickness wide branch against independent Decimal capacitance calculations.
#[test]
fn stripline_matches_independent_reference_vectors() -> TestResult {
    let rows: Vec<_> = include_str!("fixtures/stripline_reference.csv").lines().skip(1).collect();
    assert_eq!(rows.len(), 9);
    for row in rows {
        let cols: Vec<_> = row.split(',').collect();
        let [front, back, t, dk, width, z] = cols.as_slice() else {
            return Err("invalid stripline reference vector".into());
        };
        let (front, back, t, dk, width, expected): (i64, i64, i64, u32, i64, f64) =
            (front.parse()?, back.parse()?, t.parse()?, dk.parse()?, width.parse()?, z.parse()?);
        let actual = if t == 0 {
            // A real board's setup requires positive copper thickness. Test t=0 only
            // at the analytical boundary rather than interpreting missing copper as zero.
            assert_eq!(front, back);
            centered_impedance(width as f64 / (2 * front) as f64, 0.0, f64::from(dk) / 1e6)
        } else {
            let topology = if front == back { Topology::SymmetricStripline } else { Topology::AsymmetricStripline };
            let (mut session, mut request) = stack(front, back, t, dk, topology)?;
            let before = capture_with_redo(&mut session)?;
            request.width_nm = Some(width);
            let result = query(&mut session, &request)?;
            assert_eq!(result.status, CalculationStatus::Estimated, "{row}: {result:?}");
            assert_eq!(result.method.validity.in_range, Some(true));
            assert_eq!(result.estimate.as_ref().ok_or("missing estimate")?.width_nm, Some(width));
            assert_eq!(result.trial.target_z0_milliohm, None);
            assert_state_unchanged(&session, &before)?;
            result.estimate.ok_or("missing estimate")?.z0_ohms.ok_or("missing numeric impedance")?
        };
        // This tighter check also covers the 1e-6 thin-limit requirement.
        assert!((actual - expected).abs() <= expected * 1e-9, "{row}: {actual}");
    }
    Ok(())
}

/// Below W/B = 0.35 the command gives the published effective-width formula, and stays within the
/// documented deviation of an independent field solution, centred and offset.
#[test]
fn narrow_stripline_stays_near_an_independent_field_solution() -> TestResult {
    let rows: Vec<_> = include_str!("fixtures/narrow_stripline_reference.csv").lines().skip(1).collect();
    assert_eq!(rows.len(), 11);
    for row in rows {
        let cols: Vec<_> = row.split(',').collect();
        let [front, back, t, dk, width, field, formula] = cols.as_slice() else { return Err("invalid narrow stripline vector".into()) };
        let (front, back, field, formula): (i64, i64, f64, f64) = (front.parse()?, back.parse()?, field.parse()?, formula.parse()?);
        let topology = if front == back { Topology::SymmetricStripline } else { Topology::AsymmetricStripline };
        let (mut session, mut request) = stack(front, back, t.parse()?, dk.parse()?, topology)?;
        request.width_nm = Some(width.parse()?);
        let result = query(&mut session, &request)?;
        assert_eq!((result.status, result.method.validity.in_range), (CalculationStatus::Estimated, Some(true)), "{row}: {result:?}");
        let actual = result.estimate.and_then(|estimate| estimate.z0_ohms).ok_or("missing narrow stripline estimate")?;
        assert!((actual - formula).abs() <= formula * 1e-9, "{row}: {actual}");
        let documented = if front == back { 0.014 } else { 0.025 };
        assert!((actual / field - 1.0).abs() <= documented, "{row}: {actual}");
    }
    Ok(())
}

/// The impedance falls all the way across the narrow and wide forms, without a step where they
/// meet, so a target has one width.
#[test]
fn stripline_impedance_falls_smoothly_through_the_narrow_limit() {
    for q in [0.001, 0.05, 0.25] {
        let at = |thousandths: i32| centered_impedance(f64::from(thousandths) / 1e3, q, 4.2);
        assert!((50..2_000).all(|w| at(w + 1) < at(w)), "t/B {q}");
        let (before, after) = (at(349) - at(350), at(350) - at(351));
        assert!((before - after).abs() < 0.01 * before, "t/B {q}: {before} {after}");
    }
}

/// Offsetting changes Z, swapping physical gaps does not, and a centred offset request
/// collapses to the symmetric model. Both reports retain physical-side provenance.
#[test]
fn stripline_offset_is_reciprocal_with_side_specific_provenance() -> TestResult {
    let mut results = Vec::new();
    for (front, back, topology) in [
        (150_000, 250_000, Topology::AsymmetricStripline),
        (250_000, 150_000, Topology::AsymmetricStripline),
        (200_000, 200_000, Topology::AsymmetricStripline),
        (200_000, 200_000, Topology::SymmetricStripline),
    ] {
        let (mut session, mut request) = stack(front, back, 35_000, 4_200_000, topology)?;
        let before = capture_with_redo(&mut session)?;
        request.model = Some("caller preference".into());
        let result = query(&mut session, &request)?;
        assert_state_unchanged(&session, &before)?;
        let accuracy = result.method.accuracy.as_ref().ok_or("missing accuracy provenance")?;
        assert_eq!(result.status, CalculationStatus::Estimated);
        assert_eq!(result.method.cover_rule, "not applicable: buried");
        assert!(result.inputs.cover.is_none() && result.method.error_limits.is_none());
        assert!(result.unverified);
        assert_eq!(result.label, UNVERIFIED_LABEL);
        assert_eq!(result.requested_model.as_deref(), Some("caller preference"));
        let [a, b] = result.inputs.dielectric_gaps.as_slice() else { return Err("missing reference gaps".into()) };
        assert_eq!((a.side, a.thickness_nm, a.reference_layer), (ReferenceSide::Front, Some(front), request.reference_layers[1]));
        assert_eq!((b.side, b.thickness_nm, b.reference_layer), (ReferenceSide::Back, Some(back), request.reference_layers[0]));
        assert_eq!(result.method.name, "cohn-stripline");
        assert!(accuracy.statement.contains("does not bound offset error"));
        assert!(accuracy.source.contains("1954"));
        assert_eq!(result.method.supported_structures, [Topology::SymmetricStripline, Topology::AsymmetricStripline]);
        results.push(result.estimate.ok_or("missing estimate")?.z0_ohms.ok_or("missing stripline estimate")?);
    }
    let [offset, mirror, centered_asymmetric, centered_symmetric] = results.as_slice() else { return Err("missing geometry results".into()) };
    assert_eq!(offset, mirror);
    assert!(offset < centered_symmetric);
    assert_eq!(centered_asymmetric, centered_symmetric);
    Ok(())
}

/// Re-evaluate the returned whole-nanometer width and check convergence without edits.
#[test]
fn stripline_width_inverse_reaches_target_without_an_edit() -> TestResult {
    let (centred, offset) = (Topology::SymmetricStripline, Topology::AsymmetricStripline);
    // 40 ohm takes a wide strip. 50 ohm on thicker copper and 70 ohm need W/B below 0.35.
    for (back, copper, topology, target, narrow) in [
        (150_000, 17_500, centred, 40_000, false),
        (275_000, 17_500, offset, 40_000, false),
        (150_000, 17_500, centred, 50_000, false),
        (150_000, 35_000, centred, 50_000, true),
        (150_000, 17_500, centred, 70_000, true),
        (275_000, 17_500, offset, 70_000, true),
    ] {
        let (mut session, mut request) = stack(150_000, back, copper, 4_200_000, topology)?;
        let before = capture_with_redo(&mut session)?;
        let inverse = ImpedanceRequest { mode: CalculationMode::InverseWidth, width_nm: None, target_z0_milliohm: Some(target), ..request.clone() };
        let answer = query(&mut session, &inverse)?;
        assert_eq!(answer.status, CalculationStatus::Estimated);
        assert_eq!(answer.method.validity.in_range, Some(true));
        assert_eq!(answer.trial.target_z0_milliohm, Some(target));
        let z0 = answer.estimate.as_ref().ok_or("missing estimate")?.z0_ohms.ok_or("target did not produce a numeric solution")?;
        let wanted = target as f64 / 1e3;
        assert!((z0 - wanted).abs() <= 0.001 * wanted, "{target}: {z0}");
        request.width_nm = answer.estimate.ok_or("missing estimate")?.width_nm;
        let width = request.width_nm.ok_or("missing width")?;
        assert_eq!(100 * width < 35 * (300_000 + copper), narrow, "{target}: {width}");
        let forward = query(&mut session, &request)?;
        assert_eq!(forward.estimate.ok_or("missing estimate")?.z0_ohms, Some(z0));
        assert_eq!(forward.trial.target_z0_milliohm, None);
        assert_state_unchanged(&session, &before)?;
    }
    Ok(())
}

/// Check the last supported and first unsupported dimensions and dielectric values.
#[test]
fn stripline_refuses_model_range_boundaries_without_extrapolating() -> TestResult {
    let (mut session, mut request) = stack(150_000, 300_000, 100_000, 4_200_000, Topology::AsymmetricStripline)?;
    let before = capture_with_redo(&mut session)?;
    for (width, supported) in [(34_999, false), (35_000, true), (800_000, true), (800_001, false)] {
        request.width_nm = Some(width);
        let reply = query(&mut session, &request)?;
        if supported {
            assert_eq!(reply.method.validity.in_range, Some(true));
            assert_eq!(reply.status, CalculationStatus::Estimated);
        } else {
            assert_no_estimate(&reply, false);
        }
        assert_state_unchanged(&session, &before)?;
    }
    request.width_nm = Some(crate::schematic::MAX_CENTER_NM + 1);
    let params = serde_json::to_value(&request)?;
    assert!(matches!(session.execute(CALCULATE_IMPEDANCE, &params), Err(crate::CommandError::InvalidParams(reason)) if reason.contains("width_nm")));
    assert_state_unchanged(&session, &before)?;

    for (back, thickness, dk) in [(300_001, 100_000, 4_200_000), (300_000, 100_001, 4_200_000), (300_000, 100_000, 128_000_001)] {
        let (mut session, request) = stack(150_000, back, thickness, dk, Topology::AsymmetricStripline)?;
        let before = capture_with_redo(&mut session)?;
        assert_no_estimate(&query(&mut session, &request)?, false);
        assert_state_unchanged(&session, &before)?;
    }

    // Unequal gaps with symmetric_stripline stay unresolved with no numeric estimate or state edit.
    let (mut sym_session, sym_request) = stack(150_000, 250_000, 35_000, 4_200_000, Topology::SymmetricStripline)?;
    let sym_before = capture_with_redo(&mut sym_session)?;
    let unresolved = query(&mut sym_session, &sym_request)?;
    assert_eq!(unresolved.status, CalculationStatus::Unsupported);
    assert_eq!(unresolved.method.name, "cohn-stripline");
    assert!(!unresolved.method.validity.checked && unresolved.method.validity.in_range.is_none());
    assert!(unresolved.estimate.is_none());
    assert_state_unchanged(&sym_session, &sym_before)?;
    Ok(())
}

/// Refuse both out-of-bracket targets and targets missed due to whole-nanometer granularity.
#[test]
fn stripline_inverse_refuses_unreachable_targets() -> TestResult {
    let (mut session, mut request) = stack(4, 4, 1, 4_200_000, Topology::SymmetricStripline)?;
    let before = capture_with_redo(&mut session)?;
    request.width_nm = Some(5);
    let a = query(&mut session, &request)?.estimate.ok_or("missing estimate")?.z0_ohms.ok_or("missing first impedance")?;
    request.width_nm = Some(6);
    let b = query(&mut session, &request)?.estimate.ok_or("missing estimate")?.z0_ohms.ok_or("missing next impedance")?;
    request.mode = CalculationMode::InverseWidth;
    request.width_nm = None;
    for (target, in_range, reason) in [
        (1, false, "outside"),
        (1_000_000, false, "outside"),
        ((1_u64 << 53) + 1, false, "outside"),
        (((a + b) * 500.0).round() as u64, true, "0.1%"),
    ] {
        request.target_z0_milliohm = Some(target);
        let result = query(&mut session, &request)?;
        assert_no_estimate(&result, in_range);
        assert_eq!(result.trial.target_z0_milliohm, Some(target));
        assert!(result.reasons.iter().any(|message| message.contains(reason)));
        assert_state_unchanged(&session, &before)?;
    }
    Ok(())
}
