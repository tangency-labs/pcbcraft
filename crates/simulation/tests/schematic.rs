#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

use pcbcraft_engine::netlist::TerminalRef;
use pcbcraft_simulation::{Element, Model, Step, simulate_step};

#[test]
fn simulates_an_existing_native_schematic_as_a_voltage_divider() {
    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/fixtures/split/two-resistors.pc");
    let project = pcbcraft_storage::preview(&archive).unwrap();
    let netlist = project.netlist().unwrap().netlist;
    assert_eq!(netlist.components.len(), 2);
    assert_eq!(netlist.nets.len(), 1);

    let models = netlist
        .components
        .iter()
        .map(|component| (component.id.clone(), Model { pins: vec!["1".into(), "2".into()], element: Element::Resistor { ohms: 1_000.0 } }))
        .collect::<BTreeMap<_, _>>();
    let step = Step {
        source_component: None,
        positive: TerminalRef { part: netlist.components[0].id.clone(), terminal: "1".into() },
        negative: TerminalRef { part: netlist.components[1].id.clone(), terminal: "2".into() },
        volts: 5.0,
        switch_on_s: 0.0,
        rise_s: 1e-6,
        release_s: None,
        stop_s: 1e-3,
        max_step_s: 5e-6,
    };

    let missing = simulate_step(&netlist, &BTreeMap::new(), &step);
    assert!(matches!(missing, Err(message) if message.contains("needs a simulation model")));
    let result = simulate_step(&netlist, &models, &step).unwrap();
    let midpoint = result.net_volts[0].as_ref().unwrap().last().unwrap();
    let supply = result.bare_pin_volts[&step.positive].last().unwrap();
    let current = result.component_amps[&netlist.components[1].id].last().unwrap();
    assert!((midpoint - 2.5).abs() < 1e-8);
    assert!((supply - 5.0).abs() < 1e-8);
    assert!((current - 2.5e-3).abs() < 1e-8);
    assert_eq!(project.netlist().unwrap().netlist, netlist);
}

/// Each DC grid position has its own reading, and linear AC retains both requested endpoints.
#[test]
fn dc_sweep_and_ac_response_share_schematic_ports() {
    use pcbcraft_simulation::{Analysis, analyze};

    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/fixtures/split/two-resistors.pc");
    let project = pcbcraft_storage::preview(&archive).unwrap();
    let netlist = project.netlist().unwrap().netlist;
    let first = &netlist.components[0].id;
    let second = &netlist.components[1].id;
    let positive = TerminalRef { part: first.clone(), terminal: "1".into() };
    let negative = TerminalRef { part: second.clone(), terminal: "2".into() };
    let model = |element| Model { pins: vec!["1".into(), "2".into()], element };
    let mut models =
        BTreeMap::from([(first.clone(), model(Element::Resistor { ohms: 1000.0 })), (second.clone(), model(Element::Resistor { ohms: 1000.0 }))]);
    let dc = analyze(&netlist, &models, None, &positive, &negative, Analysis::Dc { volts: 5.0 }).unwrap();
    assert!((dc.net_volts[0].as_ref().unwrap()[0].re - 2.5).abs() < 1e-9);
    assert!((dc.component_amps[second][0].re - 0.0025).abs() < 1e-9);
    let sweep = analyze(&netlist, &models, None, &positive, &negative, Analysis::DcSweep { start: 0.0, stop: 5.0, step: 1.0 }).unwrap();
    assert_eq!(sweep.axis, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
    assert_eq!(sweep.net_volts[0].as_ref().unwrap().len(), sweep.axis.len());
    for (&input, midpoint) in sweep.axis.iter().zip(sweep.net_volts[0].as_ref().unwrap()) {
        assert!((input / 2.0 - midpoint.re).abs() < 1e-9);
    }
    models.insert(second.clone(), model(Element::Capacitor { farads: 1e-6 }));
    let cutoff = 1000.0 / std::f64::consts::TAU;
    let ac = analyze(
        &netlist,
        &models,
        None,
        &positive,
        &negative,
        Analysis::Ac { volts: 1.0, bias: 0.0, start_hz: cutoff, stop_hz: cutoff, points_per_decade: 24 },
    )
    .unwrap();
    assert!((ac.axis[0] - cutoff).abs() < 1e-9);
    let midpoint = ac.net_volts[0].as_ref().unwrap()[0];
    assert!((midpoint.re - 0.5).abs() < 1e-9);
    assert!((midpoint.im + 0.5).abs() < 1e-9);
    use pcbcraft_simulation::spice::{Directive, Scale, VoltageSource};
    let source = VoltageSource::default();
    let configured = |directive| analyze(&netlist, &models, None, &positive, &negative, Analysis::Configured { source, directive });
    let two = configured(Directive::Ac { scale: Scale::Linear, points: 2, start: 1000.0, stop: 3000.0 }).unwrap();
    assert_eq!(two.axis, [1000.0, 3000.0]);
    assert_eq!(two.net_volts[0].as_ref().unwrap().len(), 2);
    assert_eq!(two.component_amps[second].len(), 2);
    let tiny = configured(Directive::Dc { start: 0.0, stop: 1e-15, step: 1e-15 }).unwrap();
    assert_eq!(tiny.axis, [0.0, 1e-15]);
    assert_eq!(tiny.net_volts[0].as_ref().unwrap().len(), tiny.axis.len());
    let tiny_legacy = analyze(&netlist, &models, None, &positive, &negative, Analysis::DcSweep { start: 0.0, stop: 1e-15, step: 1e-15 }).unwrap();
    assert_eq!(tiny_legacy.axis, tiny.axis);
    let rounded = configured(Directive::Dc { start: 0.0, stop: 0.3, step: 0.1 }).unwrap();
    assert_eq!(rounded.axis, [0.0, 0.1, 0.2, 0.3]);
    for (start, stop, count) in [(0.9, 1.2, 4), (0.2, 0.3, 2)] {
        let rounded = configured(Directive::Dc { start, stop, step: 0.1 }).unwrap();
        assert_eq!(rounded.axis.len(), count);
        assert_eq!(rounded.axis.last(), Some(&stop));
    }
    let off_grid = configured(Directive::Dc { start: 0.9, stop: 1.21, step: 0.1 }).unwrap();
    assert_eq!(off_grid.axis.len(), 4);
    assert!(off_grid.axis[3] < 1.21);
    let octaves = configured(Directive::Ac { scale: Scale::Octave, points: 1000, start: 1.0, stop: 2.0 }).unwrap();
    assert_eq!(octaves.axis.len(), 1001);
    assert_eq!(octaves.axis.last(), Some(&2.0));
    assert_eq!(octaves.net_volts[0].as_ref().unwrap().len(), octaves.axis.len());
    assert!(configured(Directive::Ac { scale: Scale::Linear, points: 2, start: 1e16, stop: 1e16 + 2.0 }).is_err());
    assert!(configured(Directive::Ac { scale: Scale::Linear, points: 4, start: 1e16, stop: 1e16 + 4.0 }).is_err());
    assert!(configured(Directive::Dc { start: 1e16, stop: 1e16 + 2.0, step: 1.0 }).is_err());
    assert!(Directive::Ac { scale: Scale::Decade, points: 400, start: 1.0, stop: 1e4 }.validate().is_ok());
}

#[test]
fn transient_fft_reports_peak_frequency_and_amplitude() {
    use pcbcraft_simulation::spectrum;
    let time: Vec<_> = (0..=2048).map(|sample| f64::from(sample) / 2048.0).collect();
    let data: Vec<_> = time.iter().map(|seconds| 2.0 * (std::f64::consts::TAU * 50.0 * seconds).sin()).collect();
    let bins = spectrum::hann(&time, &data, 0.0, 1.0, 1024).unwrap();
    let (frequency, amplitude) = bins.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    assert_eq!(frequency, 50.0);
    assert!((amplitude - 2.0).abs() < 1e-8);
    assert!(spectrum::hann(&[0.0, 1.0], &[-1e308, 1e308], 0.0, 1.0, 16).is_err());
    assert!(spectrum::hann(&[0.0, 1e-310], &[0.0, 1.0], 0.0, 1e-310, 16).is_err());
}

/// Exercise differential and pin readings, escaped targets, numeric range, and parser error handling.
#[test]
fn live_expressions_evaluate_differential_and_complex_probes() {
    use pcbcraft_simulation::{
        Complex64,
        expression::{Signal, evaluate},
    };
    let lookup = |signal: Signal<'_>, name: &str| match (signal, name) {
        (Signal::Voltage, "extreme") => Some(Complex64::new(1e300, 1e-30)),
        (Signal::Voltage, "one") => Some(Complex64::new(2.0, 1.0)),
        (Signal::Voltage, "rail (sense)") => Some(Complex64::new(4.0, 2.0)),
        (Signal::Voltage, "two") => Some(Complex64::new(1.0, 1.0)),
        (Signal::Current, "R1") => Some(Complex64::new(0.001, 0.0)),
        (Signal::PinCurrent("2"), "R1") => Some(Complex64::new(-0.001, 0.0)),
        (Signal::Voltage, r#"A"B,C"#) => Some(Complex64::ONE),
        _ => None,
    };
    assert_eq!(evaluate("V(one, two) - 1e3 * I(R1)", lookup).unwrap(), Complex64::ZERO);
    assert_eq!(evaluate("phase(V(one) - 2)", lookup).unwrap(), Complex64::new(90.0, 0.0));
    assert_eq!(evaluate(r#"V("rail (sense)", two)"#, lookup).unwrap(), Complex64::new(3.0, 1.0));
    assert_eq!(evaluate(r#"V("A\"B,C")"#, lookup).unwrap(), Complex64::ONE);
    assert_eq!(evaluate("I(R1, 2)", lookup).unwrap(), Complex64::new(-0.001, 0.0));
    assert_eq!(evaluate("1e200 / 1e200", lookup).unwrap(), Complex64::ONE);
    assert_eq!(evaluate("imag(V(extreme) / 1)", lookup).unwrap(), Complex64::new(1e-30, 0.0));
    let imaginary_divisor = |_: Signal<'_>, name: &str| match name {
        "extreme" => Some(Complex64::new(1e300, 1e-30)),
        "imaginary" => Some(Complex64::I),
        _ => None,
    };
    assert_eq!(evaluate("V(extreme) / V(imaginary)", imaginary_divisor).unwrap(), Complex64::new(1e-30, -1e300));
    let net = "😀".repeat(200);
    let expression = format!("V(\"{net}\")");
    assert_eq!(evaluate(&expression, |_, name| (name == net).then_some(Complex64::ONE)).unwrap(), Complex64::ONE);
    let nested = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    assert!(evaluate(&nested, lookup).is_err());
    assert!(evaluate("V(missing)", lookup).is_err());
    assert!(evaluate("1 / 0", lookup).is_err());
}

#[test]
fn spice_directives_and_source_clauses_drive_the_native_fixture() {
    use pcbcraft_simulation::{
        Analysis, analyze,
        spice::{Directive, VoltageSource, Wave},
    };

    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/tests/fixtures/split/two-resistors.pc");
    let project = pcbcraft_storage::preview(&archive).unwrap();
    let netlist = project.netlist().unwrap().netlist;
    let models = netlist
        .components
        .iter()
        .map(|component| (component.id.clone(), Model { pins: vec!["1".into(), "2".into()], element: Element::Resistor { ohms: 1_000.0 } }))
        .collect::<BTreeMap<_, _>>();
    let positive = TerminalRef { part: netlist.components[0].id.clone(), terminal: "1".into() };
    let negative = TerminalRef { part: netlist.components[1].id.clone(), terminal: "2".into() };
    assert!(VoltageSource::parse("   ").is_err());
    assert!(VoltageSource::parse("DC 0").is_ok());
    assert!(VoltageSource::parse("DC 5 PULSE(0 4 0 100m 200m 300m 600m)").is_ok());
    assert!(VoltageSource::parse("DC 5 PULSE(0 4 0 100m 200m 300m 590m)").is_err());
    let source = VoltageSource::parse("DC 5 AC 1 90 PULSE(0 4 1m 10u 10u 2m 8m)").unwrap();
    assert_eq!(source, VoltageSource::parse(&source.clause().unwrap()).unwrap());
    assert_eq!(Directive::parse(".op", "V1").unwrap(), Directive::OperatingPoint);
    assert!(Directive::parse(".dc V7 0 5 0.1", "V1").is_err());
    assert!(Directive::parse(".tran 5u 4m\n.include extra.cir", "V1").is_err());
    assert!(VoltageSource::parse("DC 5 foo").is_err());

    let solve = |source, directive: &str| {
        analyze(&netlist, &models, None, &positive, &negative, Analysis::Configured { source, directive: Directive::parse(directive, "V1").unwrap() })
            .unwrap()
    };
    let dc = solve(source, ".op");
    assert!((dc.bare_pin_volts[&positive][0].re - 5.0).abs() < 1e-9);
    let ac = solve(source, ".ac lin 3 1k 3k");
    assert_eq!(ac.axis, [1000.0, 2000.0, 3000.0]);
    assert!((ac.net_volts[0].as_ref().unwrap()[0].im - 0.5).abs() < 1e-9);

    let transient = solve(source, ".tran 5u 4m 0 5u");
    let supply = &transient.bare_pin_volts[&positive];
    let sample = |time| transient.axis.partition_point(|point| *point <= time).saturating_sub(1);
    assert!(supply[sample(0.5e-3)].re.abs() < 1e-8);
    assert!((supply[sample(2.0e-3)].re - 4.0).abs() < 1e-8);
    assert!(supply[sample(3.5e-3)].re.abs() < 1e-8);

    let constant = VoltageSource::parse("DC 3").unwrap();
    assert_eq!(constant.wave, Wave::Constant);
    let held = solve(constant, ".tran 5u 4m");
    assert!(held.bare_pin_volts[&positive].iter().all(|value| (value.re - 3.0).abs() < 1e-8));

    let sine = VoltageSource::parse("SIN(0 2 1k)").unwrap();
    let transient = solve(sine, ".tran 1u 1m");
    let maximum = transient.bare_pin_volts[&positive].iter().map(|sample| sample.re).fold(0.0, f64::max);
    assert!((maximum - 2.0).abs() < 1e-4);
}
