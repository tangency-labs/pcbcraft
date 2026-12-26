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
    // Wire matching terminals in reverse order in one batch, then refresh derived state once.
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
    let mut project = project;
    project.named_graph = Arc::default();
    let source =
        erc::ErcSource { snapshot: Arc::new(project), session: Arc::new(()), severities: erc::Severities::default(), opening: 0, revision: 1 };
    let mut job = erc::ErcJob::new(source.clone());
    loop {
        erc::batch::OBSERVED.set(0);
        let done = job.step(1);
        assert!(erc::batch::OBSERVED.get() <= 1);
        assert!(source.snapshot.named_graph.get().is_none());
        if done {
            break;
        }
    }
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&report).unwrap());
    let inputs = report.undriven_input().unwrap();
    let outputs = report.multiply_driven().unwrap();
    assert_eq!((report.total_findings, report.total_errors()), (1536, 1024));
    assert_eq!(report.pin_conflict().unwrap().total_findings, 512);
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
