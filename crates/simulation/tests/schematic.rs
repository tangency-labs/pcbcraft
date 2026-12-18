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

/// Run the example flasher for three seconds through PCBcraft's analysis path, which puts a
/// zero-volt probe at every mapped terminal. Return the time and the voltage between the two
/// collectors. `adjust` can change the bundled transistor parameters.
fn flasher(adjust: impl FnOnce(&mut BTreeMap<String, String>)) -> Vec<(f64, f64)> {
    use pcbcraft_engine::library::parse_symbol;
    use pcbcraft_simulation::{
        Analysis, analyze,
        spice::{Directive, VoltageSource, Wave},
    };

    let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    let mut netlist = pcbcraft_storage::preview(&archive).unwrap().netlist().unwrap().netlist;
    let connector = |reference: &str| netlist.components.iter().find(|part| part.reference == reference).unwrap().id.clone();
    let (supply, header) = (connector("J1"), connector("J2"));
    netlist.components.retain(|part| part.id != header);
    for net in &mut netlist.nets {
        net.terminals.retain(|terminal| terminal.part != header);
    }

    let diode = parse_symbol(include_str!("../../../libraries/simulation/symbols/diode.json")).unwrap().simulation.unwrap();
    let mut npn = parse_symbol(include_str!("../../../libraries/simulation/symbols/npn.json")).unwrap().simulation.unwrap();
    adjust(&mut npn.parameters);
    let two_pin = |element| Model { pins: vec!["1".into(), "2".into()], element };
    let mut models = BTreeMap::new();
    for part in &netlist.components {
        let model = match part.reference.as_str() {
            "R1" | "R2" => two_pin(Element::Resistor { ohms: 470.0 }),
            "R3" => two_pin(Element::Resistor { ohms: 100_000.0 }),
            // A small mismatch starts the two otherwise identical stages at different times.
            "R4" => two_pin(Element::Resistor { ohms: 91_000.0 }),
            "C1" | "C2" => two_pin(Element::Capacitor { farads: 4.7e-6 }),
            "C3" => two_pin(Element::Capacitor { farads: 100e-9 }),
            "C4" => two_pin(Element::Capacitor { farads: 10e-6 }),
            "D1" | "D2" => two_pin(Element::Semiconductor { model: diode.model, parameters: diode.parameters.clone() }),
            "Q1" | "Q2" => Model {
                pins: vec!["3".into(), "1".into(), "2".into()],
                element: Element::Semiconductor { model: npn.model, parameters: npn.parameters.clone() },
            },
            _ => continue,
        };
        models.insert(part.id.clone(), model);
    }

    let terminal = |pin: &str| TerminalRef { part: supply.clone(), terminal: pin.into() };
    let source = VoltageSource {
        dc: 5.0,
        ac: 1.0,
        phase_deg: 0.0,
        wave: Wave::Pulse { low: 0.0, high: 3.3, delay: 0.01, rise: 100e-6, fall: 100e-6, width: 4.0, period: 5.0 },
    };
    let directive = Directive::Transient { step: 200e-6, stop: 3.0, start: 0.0, max_step: 200e-6 };
    let samples = analyze(&netlist, &models, Some(&supply), &terminal("1"), &terminal("2"), Analysis::Configured { source, directive }).unwrap();
    assert!(samples.axis.last().unwrap() >= &2.99);

    let collector = |name| {
        let index = netlist.nets.iter().position(|net| net.name == name).unwrap();
        samples.net_volts[index].as_ref().unwrap()
    };
    samples.axis.iter().zip(collector("COL_A").iter().zip(collector("COL_B"))).map(|(time, (left, right))| (*time, left.re - right.re)).collect()
}

/// Both sides must keep switching, with the period and swing that the same circuit has in
/// independent simulators. The first switching instant depends on the integration method and is
/// left out.
fn assert_sustained_oscillation(samples: &[(f64, f64)]) {
    let (mut side, mut rises) = (0, Vec::new());
    for &(time, difference) in samples.iter().filter(|(_, difference)| difference.abs() > 1.0) {
        let now = if difference > 0.0 { 1 } else { -1 };
        if side == -1 && now == 1 {
            rises.push(time);
        }
        side = now;
    }
    assert!(rises.len() >= 5, "expected sustained collector alternation, got rises at {rises:?}");
    for pair in rises.windows(2).skip(1) {
        let period = pair[1] - pair[0];
        assert!((period - 0.3134).abs() < 0.003, "period {period} s in {rises:?}");
    }
    // A run that stops switching early would still pass the checks above, so the last rise must
    // be within one period, plus the 200 µs sampling step, of the end of the transient.
    let (end, last) = (samples.last().map_or(0.0, |(time, _)| *time), rises[rises.len() - 1]);
    assert!(end - last <= 0.3134 + 0.003 + 200e-6, "no rise in the last {} s before {end} s: {rises:?}", end - last);
    let settled = samples.iter().filter(|(time, _)| *time > rises[0]).map(|(_, difference)| *difference);
    let (low, high) = settled.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| (low.min(value), high.max(value)));
    assert!((low + 2.67).abs() < 0.03 && (high - 2.68).abs() < 0.03, "swing from {low} V to {high} V");
}

/// The shipped transistor model must let both sides of the example flasher switch repeatedly.
#[test]
fn bundled_npn_model_oscillates_in_the_dual_led_flasher() {
    assert_sustained_oscillation(&flasher(|npn| assert_eq!((npn["CJE"].as_str(), npn["CJC"].as_str()), ("8p", "4p"))));
}

/// Without junction capacitance each switch is a jump, and the zero-volt probes used to stop the
/// solver at about 27.5 ms with "timestep too small".
#[test]
fn an_npn_without_junction_capacitance_completes_the_flasher() {
    assert_sustained_oscillation(&flasher(|npn| npn.retain(|name, _| !matches!(name.as_str(), "CJE" | "CJC"))));
}

/// The same idealized circuit without any probe, straight through the pinned solver.
#[test]
fn the_unprobed_flasher_deck_completes() {
    let deck = "Flasher without probes
V1 rail 0 DC 5 AC 1 PULSE(0 3.3 10m 100u 100u 4 5)
R1 rail led_a 470
R2 rail led_b 470
R3 rail base_a 100k
R4 rail base_b 91k
C1 col_a base_b 4.7u
C2 col_b base_a 4.7u
C3 rail 0 100n
C4 rail 0 10u
D3 led_a col_a generic_d
D4 led_b col_b generic_d
Q3 col_a base_a 0 generic_q
Q4 col_b base_b 0 generic_q
.model generic_d D(IS=1p N=1)
.model generic_q NPN(IS=10f BF=100)
.tran 200u 3 0 200u
.end
";
    let parsed = dune_netlist::parse_str("flasher.cir", deck);
    assert!(parsed.is_clean());
    let (mut session, _) = dune_core::Session::from_netlist(&parsed.netlist).unwrap();
    let plot = session.run().unwrap().0.remove(0);
    let column = |name: &str| plot.column(name).unwrap();
    let difference = column("v(col_a)").iter().zip(column("v(col_b)")).map(|(left, right)| left - right);
    assert_sustained_oscillation(&column("time").iter().copied().zip(difference).collect::<Vec<_>>());
}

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
