use super::super::{Area, Operation, Regions, arrangement, kernel};

/// Equal-circle lens area in nm². The series avoids cancellation near tangency.
fn lens_area(offset_nm: i64) -> f64 {
    let radius = 200_000.0;
    let penetration = (-offset_nm).max(0) as f64;
    let angle = 4. * (penetration / (4. * radius)).sqrt().asin();
    let square = angle * angle;
    radius * radius * angle * square * (1. / 6. - square / 120. + square * square / 5040.)
}

/// Use the input areas' numerical bounds and the existing planar differential allowance.
fn areas_agree(a: Area, b: Area) -> bool {
    (a.value_nm2 - b.value_nm2).abs() <= 20. + a.error_bound_nm2 + b.error_bound_nm2
}

/// Compare deterministically varied analytic copper against SolidCore wherever it
/// can produce a reference. Check the selected fast implementation directly too.
#[test]
fn analytic_booleans_match_solidcore_on_copper_profiles() {
    let mut cases = Vec::new();
    for origin in [[0, 0], [-71_000_000, 42_000_000], [915_000_000, -904_000_000]] {
        let mut state = 0x3941_afe1_u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            i64::from(state >> 16)
        };
        let at = |x, y| [origin[0] + x, origin[1] + y];
        for _ in 0..6 {
            let capsule = |a, b, r| Regions::rounded_core(&[a, b], r).unwrap();
            let a = capsule(at(-410_000, next()), at(380_000, 140_000 + next()), 186_001.5 + next() as f64);
            let b = capsule(at(-160_000, -310_000 + next()), at(220_000 + next(), 355_000), 102_000.5 + next() as f64);
            cases.push(("seeded capsules", origin, a, b, None));
        }
        for offset in [-100, -2, 0, 2, 100] {
            let a = Regions::circle(at(0, 0), 400_000).unwrap();
            let b = Regions::circle(at(400_000 + offset, 0), 400_000).unwrap();
            cases.push(("near-tangent circles", origin, a, b, Some(offset)));
        }

        let board = Regions::polygon(&[at(-800_000, -800_000), at(800_000, -800_000), at(800_000, 800_000), at(-800_000, 800_000)]).unwrap();
        let mut holed = board;
        for x in [-350_000, 350_000] {
            let drill = Regions::circle(at(x, 0), 280_000).unwrap();
            holed = kernel::boolean(&holed, &drill, Operation::Difference).unwrap();
        }
        let route = Regions::circular_stroke(at(0, 0), 405_000., -0.76, 4.5, 115_000.5).unwrap();
        cases.push(("holed board and circular route", origin, holed, route, None));
    }

    let mut fast_count = 0;
    let mut arrangement_count = 0;
    let mut reference_count = 0;
    let mut kernel_fallback_count = 0;
    let mut collapsed_lenses = 0;
    let mut disagreements = Vec::new();
    for (index, (kind, origin, a, b, offset)) in cases.into_iter().enumerate() {
        for op in [Operation::Union, Operation::Difference, Operation::Intersection] {
            let reference = kernel::boolean(&a, &b, op).ok();
            reference_count += usize::from(reference.is_some());
            if reference.is_none() && offset.is_none() {
                continue;
            }
            let label = format!("case {index} {kind} at {origin:?}, {op:?}");
            let arrangement = arrangement::boolean(&a, &b, op);
            arrangement_count += usize::from(arrangement.is_some());
            let fast = arrangement.is_some();
            let output = a.boolean(&b, op).unwrap();
            let fell_back = output.prepared.get().is_some();
            kernel_fallback_count += usize::from(fell_back);
            fast_count += usize::from(fast && !fell_back);
            if fast && fell_back {
                disagreements.push(format!("{label}: public Boolean unexpectedly used the reference kernel"));
            }

            let circle_area = std::f64::consts::PI * 200_000_f64.powi(2);
            let oracle = offset.map(|offset| {
                let lens = lens_area(offset);
                let value_nm2 = match op {
                    Operation::Union => 2. * circle_area - lens,
                    Operation::Difference => circle_area - lens,
                    Operation::Intersection => lens,
                };
                Area { value_nm2, error_bound_nm2: 0. }
            });
            let expected = oracle.or_else(|| reference.as_ref().map(|region| region.area().unwrap())).unwrap();
            for (source, region) in [("public Boolean", Some(&output)), ("arrangement", arrangement.as_ref())] {
                let Some(region) = region else { continue };
                let found = region.area().unwrap();
                if !areas_agree(found, expected) || region.is_empty() != (expected.value_nm2 == 0.) {
                    disagreements.push(format!("{label}: {source} area/contact {found:?} vs expected {expected:?}"));
                }
            }
            if let Some(offset) = offset
                && offset < 0
            {
                let lens_midpoint = [origin[0] + 200_000 + offset / 2, origin[1]];
                if output.contains(lens_midpoint).unwrap() != Some(op != Operation::Difference) {
                    disagreements.push(format!("{label}: incorrect shared-lens midpoint membership"));
                }
            }
            if let (Some(oracle), Some(reference)) = (oracle, reference.as_ref()) {
                let reference = reference.area().unwrap();
                if !areas_agree(reference, oracle) {
                    // SolidCore may snap a 2 nm overlap into tangency. Confirm it
                    // lost precisely the lens instead of accepting arbitrary drift.
                    let tangent_area = match op {
                        Operation::Union => 2. * circle_area,
                        Operation::Difference => circle_area,
                        Operation::Intersection => 0.,
                    };
                    if offset == Some(-2) && areas_agree(reference, Area { value_nm2: tangent_area, error_bound_nm2: 0. }) {
                        collapsed_lenses += 1;
                    } else {
                        disagreements.push(format!("{label}: kernel area {reference:?} vs analytic {oracle:?}"));
                    }
                }
            }
            let Some(reference) = reference else { continue };
            for x in -8..=8 {
                for y in -8..=8 {
                    let point = [origin[0] + x * 91_003 + 29, origin[1] + y * 91_007 + 43];
                    if let (Some(found), Some(expected)) = (output.contains(point).unwrap(), reference.contains(point).unwrap())
                        && found != expected
                    {
                        disagreements.push(format!("{label}: analytic point membership differs at {point:?}"));
                    }
                }
            }
        }
    }
    eprintln!(
        "Fast comparisons: {fast_count}/{reference_count}, {arrangement_count} arrangement results, {kernel_fallback_count} public kernel fallbacks, {collapsed_lenses} kernel lens collapses"
    );
    assert!(reference_count >= 75, "only {reference_count} reference operations succeeded");
    assert!(arrangement_count >= 18, "only {arrangement_count} arrangement operations succeeded");
    assert!(fast_count >= 18, "only {fast_count} operations exercised a fast path");
    assert!(disagreements.is_empty(), "{}\nFast comparisons: {fast_count}/{reference_count}", disagreements.join("\n"));
}

#[test]
fn sub_nanometre_split_declines_the_arrangement() {
    use super::super::{Loop2, Region2, Vec2, checked};

    let stock = Regions::polygon(&[[0, 0], [1_000_000, 0], [1_000_000, 1_000_000], [0, 1_000_000]]).unwrap();
    // Long input edges intersect the bottom boundary a fractional nanometre
    // from its corner. The difference would retain a standalone 0.5 nm edge.
    let cut = |x: f64| {
        let outer = Loop2::polygon(&[Vec2::new(x, -0.3), Vec2::new(2.0, -0.3), Vec2::new(2.0, 0.5), Vec2::new(x, 0.5)]);
        checked(vec![Region2 { outer, holes: Vec::new() }]).unwrap()
    };
    let narrow = cut(0.5e-6);
    assert!(arrangement::boolean(&stock, &narrow, Operation::Difference).is_none());
    let reference = kernel::boolean(&stock, &narrow, Operation::Difference).unwrap();
    let actual = stock.boolean(&narrow, Operation::Difference).unwrap();
    assert!(actual.prepared.get().is_some());
    assert!(areas_agree(actual.area().unwrap(), reference.area().unwrap()));

    let ordinary = cut(8e-6);
    let result = arrangement::boolean(&stock, &ordinary, Operation::Difference).expect("longer split remains eligible");
    assert_eq!(result.contains([4, 250_000]).unwrap(), Some(true));
    assert_eq!(result.contains([12, 250_000]).unwrap(), Some(false));
}

/// Keep the short closing arc separate when the kernel would treat the merge as a circle.
#[test]
fn nearly_full_turn_remains_split() {
    use solidcore_record::Seg2;
    let center = super::super::Vec2::new(0.0, 0.0);
    let arc = |start: f64, sweep: f64| Seg2::Arc { center, radius: 1.0, start: start.to_radians(), sweep: sweep.to_radians() };
    let first = arc(0.0, 180.0);
    assert!(super::merge_edges(first, arc(180.0, 179.995)).is_none());
    assert!(super::merge_edges(first, arc(180.0, 179.98)).is_some());
    assert!(super::merge_edges(first, arc(180.0, 180.0)).is_some());
}
