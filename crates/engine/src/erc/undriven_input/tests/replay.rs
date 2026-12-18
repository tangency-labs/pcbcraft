use super::*;
use crate::schematic::Wire;

fn many_nets(count: usize) -> Project {
    let mut symbol: Value = serde_json::from_str(&one_pin_symbol_json("pin-input", ElectricalType::Input)).unwrap();
    symbol["format"] = json!("pcbcraft-symbol/7");
    let mut terminals = Vec::new();
    let mut pins = Vec::new();
    for i in 0..count {
        let id = (i + 1).to_string();
        let kind = if i % 2 == 0 { "input" } else { "output" };
        terminals.push(json!({"id": id, "electrical_type": kind}));
        pins.push(json!({"terminal": id, "at_nm": [0, i * 90_000]}));
    }
    symbol["terminals"] = json!(terminals);
    symbol["units"][0]["pins"] = json!(pins);
    let mut session = session_with_input(symbol.to_string());
    place_pin(&mut session, ElectricalType::Input, 0, 0);
    place_pin(&mut session, ElectricalType::Input, 25_400_000, 0);
    let mut project = session.project().unwrap().clone();
    let left = project.symbols()[0].terminals();
    let right = project.symbols()[1].terminals();
    let wires = Arc::make_mut(&mut project.sheet_mut().wires);
    for (i, (a, b)) in left.into_iter().zip(right).enumerate().rev() {
        wires.push(Wire { ordinal: 100 + i as u64, endpoints: [WireEndpoint::Terminal(a), WireEndpoint::Terminal(b)], bends: None, locked: false });
    }
    Session::invalidate_derived(None, &mut project);
    project.reconcile_nets(None).unwrap();
    project
}

#[test]
fn many_nets_keep_exact_counts_and_the_first_rows() {
    let project = many_nets(1024);
    let report = erc::run(&project, 1);
    let inputs = report.undriven_input().unwrap();
    let outputs = report.multiply_driven().unwrap();
    assert_eq!((report.total_findings, report.total_errors()), (1024, 512));
    assert_eq!((inputs.total_findings, outputs.total_findings, outputs.total_errors), (512, 512, 512));
    assert!(inputs.truncated && outputs.truncated);
    assert_eq!((inputs.findings.len(), outputs.findings.len()), (256, 256));
    for (i, (input, output)) in inputs.findings.iter().zip(&outputs.findings).enumerate() {
        assert_eq!(input.receivers[0].target.terminal, (2 * i + 1).to_string());
        assert_eq!(output.drivers[0].target.terminal, (2 * i + 2).to_string());
        assert_eq!((input.receivers.len(), output.drivers.len()), (2, 2));
        assert!(input.receivers.iter().chain(&output.drivers).all(|pin| pin.appearances.len() == 1));
    }
}

#[test]
fn matched_erc_replay() {
    use std::io::Write;
    if let Ok(case) = std::env::var("ERC_REPLAY_CASE") {
            let (size, rules) = case.split_once(':').unwrap();
            let count = size.parse().unwrap();
            let n = rules.parse().unwrap();
            let project = many_nets(count);
            let mut times = Vec::new();
            let mut totals = Vec::new();
            for _ in 0..11 {
                let start = std::time::Instant::now();
                let report = erc::replay(&project, 1, n);
                times.push(start.elapsed().as_micros());
                totals = report.rules.iter().map(|r| (r.total_findings, r.result.total_errors())).collect();
            }
            times.remove(0);
            times.sort();
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let peak = status.lines().find(|l| l.starts_with("VmHWM")).unwrap().split_whitespace().nth(1).unwrap();
            write!(std::io::stderr(), "{case} us={} KiB={peak} {totals:?};", (times[4]+times[5]) as f64 / 2.0).unwrap();
            return;
    }
    let mut data = String::new();
    for case in ["1024:3", "1024:5", "64:3", "64:5"] {
        let result = std::process::Command::new(std::env::current_exe().unwrap()).args(["matched_erc_replay", "--nocapture"]).env("ERC_REPLAY_CASE", case).output().unwrap();
        data.push_str(&String::from_utf8_lossy(&result.stderr));
    }
    // The remote runner only returns the diagnostic channel, not test stdout.
    panic!("{data}");
}
