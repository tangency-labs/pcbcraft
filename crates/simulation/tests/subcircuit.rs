#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;

use dune_core::Session;
use pcbcraft_engine::library::parse_symbol;
use pcbcraft_simulation::subcircuit::inspect_model;

const MODEL: &str = ".SUBCKT Gain InP InN\n* Supplies are listed before the output\n+ VCC VEE OUT PARAMS: A=2\nEout OUT VEE InP InN {A}\n.ENDS Gain\n.SUBCKT Load A B resistance = 1k\nR1 A B {resistance}\n.ENDS Load\n";

/// Change pin captions and graphic order, bind by ordinal terminal ID, and solve the SPICE instance.
#[test]
fn symbol_edits_preserve_spice_port_order() {
    let candidates = inspect_model(MODEL).unwrap();
    let gain = &candidates[0];
    assert_eq!(gain.name, "Gain");
    assert_eq!(gain.ports.iter().map(|port| port.name.as_str()).collect::<Vec<_>>(), ["InP", "InN", "VCC", "VEE", "OUT"]);
    assert_eq!(candidates[1].ports.len(), 2);

    let mut symbol = gain.symbol_document("gain-model").unwrap();
    // The user may rearrange the graphics and rename an input in the Symbol Editor.
    symbol["units"][0]["pins"].as_array_mut().unwrap().reverse();
    symbol["terminals"][0]["name"] = "Positive input".into();
    let symbol = parse_symbol(&symbol.to_string()).unwrap();
    assert_eq!(symbol.pins()[0].name.as_deref(), Some("Positive input"));
    let by_terminal: BTreeMap<String, String> = symbol
        .pins()
        .iter()
        .map(|pin| {
            let node = match pin.name.as_deref().unwrap() {
                "Positive input" => "plus",
                "InN" => "minus",
                "VCC" => "supply",
                "VEE" => "0",
                "OUT" => "output",
                name => panic!("Unexpected port {name}"),
            };
            (pin.number.clone(), node.into())
        })
        .collect();
    let nodes = gain.ordered_nodes(&by_terminal).unwrap();
    assert_eq!(nodes, ["plus", "minus", "supply", "0", "output"]);
    let deck = format!("Gain fixture\n{MODEL}Vp plus 0 2\nVm minus 0 1\nVdd supply 0 5\nXgain {} {}\n.op\n.end", nodes.join(" "), gain.name);
    let parsed = dune_netlist::parse_str("gain.cir", &deck);
    assert!(parsed.is_clean(), "{:?}", parsed.diags);
    let (mut session, _) = Session::from_netlist(&parsed.netlist).unwrap();
    let (result, _) = session.run().unwrap();
    assert!((result[0].column("v(output)").unwrap()[0] - 2.0).abs() < 1e-9);
}

#[test]
fn preview_reports_unresolved_model_files_and_duplicate_declarations() {
    assert!(matches!(inspect_model(".include other.lib"), Err(message) if message.contains("other.lib")));
    assert!(matches!(
        inspect_model(".subckt gain a b\n.ends\n.subckt GAIN a b\n.ends"),
        Err(message) if message.contains("more than once")
    ));
}
