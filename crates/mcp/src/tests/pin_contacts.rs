//! A pin end connects to a wire running through it whichever was placed first, and
//! `schematic.draw_wire` joins touching targets (#967). Each case checks that inspection, the
//! exported netlist and the no-connect check agree about which pins are connected.

use serde_json::{Value, json};

use super::{body, call, server};
use crate::Server;

/// One schematic edited only through headless MCP calls, tracking the latest revision.
struct Sheet {
    server: Server,
    state: Value,
}

const MM: i64 = 1_000_000;

/// A point in whole millimetres times 100, so 20.32 mm is `point(2032, 0)`.
fn point(x: i64, y: i64) -> Value {
    json!({"x_nm": x * MM / 100, "y_nm": y * MM / 100})
}

impl Sheet {
    /// Open a new empty project.
    fn new() -> Self {
        let mut server = server();
        let state = body(&call(&mut server, "execute", json!({"command":"project.new","params":{}})));
        Self { server, state }
    }

    /// Run one command at the current revision; an error result is returned unchanged.
    fn run(&mut self, command: &str, mut params: Value) -> Result<Value, Value> {
        params["expected_revision"] = self.state["revision"].clone();
        let result = call(&mut self.server, "execute", json!({"command":command,"params":params}));
        if result["isError"] == true {
            return Err(result);
        }
        self.state = body(&result);
        Ok(self.state.clone())
    }

    /// Run one command that must succeed.
    fn apply(&mut self, command: &str, params: Value) -> Value {
        self.run(command, params.clone()).unwrap_or_else(|error| panic!("{command} {params}: {error}"))
    }

    fn symbols(&self) -> Vec<Value> {
        self.state["project"]["schematic"]["symbols"].as_array().cloned().unwrap_or_default()
    }

    /// Place a bundled resistor centred at `at`, unconnected from pins it touches, and return its symbol ID.
    fn resistor(&mut self, at: Value, rotation: i64) -> String {
        let before: Vec<_> = self.symbols().iter().map(|symbol| symbol["id"].clone()).collect();
        self.apply(
            pcbcraft_engine::PLACE_SYMBOL,
            json!({"definition":"resistor","x_nm":at["x_nm"],"y_nm":at["y_nm"],"rotation":rotation,"connect_pins":false}),
        );
        let placed = self.symbols().into_iter().find(|symbol| !before.contains(&symbol["id"])).expect("a new symbol");
        placed["id"].as_str().unwrap().to_owned()
    }

    /// The current position of one pin.
    fn pin(&self, symbol: &str, terminal: &str) -> Value {
        let symbol = self.symbols().into_iter().find(|s| s["id"] == symbol).expect("symbol");
        let pin = symbol["pins"].as_array().unwrap().iter().find(|pin| pin["number"] == terminal).expect("pin").clone();
        json!({"x_nm": pin["x_nm"], "y_nm": pin["y_nm"]})
    }

    /// The index of the inspected net holding this pin, after checking that the no-connect
    /// check agrees on whether the pin is connected. The exported netlist lists the pin as
    /// unconnected when it has no net or only an unnamed placeholder group of wire stubs.
    fn net(&mut self, symbol: &str, terminal: &str) -> Option<usize> {
        let reference = json!({"symbol": symbol, "terminal": terminal});
        let nets = self.state["project"]["schematic"]["netlist"]["nets"].as_array().cloned().unwrap_or_default();
        let net = nets.iter().position(|net| net["terminals"].as_array().is_some_and(|terminals| terminals.contains(&reference)));
        let part = self.symbols().into_iter().find(|s| s["id"] == symbol).unwrap()["component_id"].clone();
        let exported =
            body(&call(&mut self.server, "execute", json!({"command":pcbcraft_engine::netlist::EXPORT_NETLIST,"params":{},"inspect":false})));
        let file: Value = serde_json::from_str(exported["netlist"]["files"][0]["contents"].as_str().expect("netlist text")).unwrap();
        let target = json!({"part": part, "terminal": terminal});
        let floating = file["unconnected"].as_array().unwrap().contains(&target);
        let check = body(&call(&mut self.server, "execute", json!({"command":pcbcraft_engine::no_connect::CHECK,"params":{},"inspect":false})));
        let warned = check["no_connect_check"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["rule"] == "unconnected_pin" && finding["target"] == target);
        let placeholder = net.is_some_and(|index| nets[index]["placeholder"] == json!(true));
        assert_eq!(net.is_none() || placeholder, floating, "netlist export disagrees for {reference}");
        assert_eq!(net.is_none(), warned, "no-connect check disagrees for {reference}");
        net
    }

    fn wire_count(&self) -> usize {
        self.state["project"]["schematic"]["wires"].as_array().map_or(0, Vec::len)
    }
}

/// The ends of a horizontal wire through pin 2 of an upright resistor, 20.32 mm either side.
fn bus_through(sheet: &Sheet, symbol: &str) -> (Value, Value) {
    let pin = sheet.pin(symbol, "2");
    let at = |dx: i64| json!({"x_nm": pin["x_nm"].as_i64().unwrap() + dx * MM / 100, "y_nm": pin["y_nm"]});
    (at(-2032), at(2032))
}

/// Drawing a wire straight through an already placed pin connects that pin, as placing the
/// part onto the wire already did; the result does not depend on the edit order.
#[test]
fn pin_on_a_wire_connects_whichever_comes_first() {
    // Part first, then the wire through its pin.
    let mut first = Sheet::new();
    let a = first.resistor(point(0, 1524), 90);
    let (from, to) = bus_through(&first, &a);
    first.apply(pcbcraft_engine::DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
    assert!(first.net(&a, "2").is_some(), "the pin lying on the new wire joins it");
    assert_eq!(first.net(&a, "1"), None, "the other pin is not on the wire");
    assert_eq!(first.wire_count(), 2, "the new wire is split at the pin");

    // Wire first, then the part on it.
    let mut second = Sheet::new();
    let probe = second.resistor(point(0, 1524), 90);
    let (from, to) = bus_through(&second, &probe);
    second.apply(pcbcraft_engine::DELETE_SYMBOL, json!({"symbol":probe}));
    second.apply(pcbcraft_engine::DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
    let b = second.resistor(point(0, 1524), 90);
    assert!(second.net(&b, "2").is_some());
    assert_eq!(second.net(&b, "1"), None);
    let nets = |sheet: &Sheet| sheet.state["project"]["schematic"]["netlist"]["nets"].as_array().map(Vec::len);
    assert_eq!(nets(&first), Some(1));
    assert_eq!(nets(&first), nets(&second), "both orders give the same nets");

    // Undo removes the drawn wire and its connection as one step.
    first.state = body(&call(&mut first.server, "execute", json!({"command":"edit.undo","params":{}})));
    assert_eq!(first.wire_count(), 0);
    assert_eq!(first.net(&a, "2"), None);
}

/// Moving a part off a wire with `disconnect` leaves the wire behind and the pin floating;
/// moving it back onto the wire reconnects it. An ordinary move drags the wire with it.
#[test]
fn moving_a_part_off_a_wire_disconnects_its_pin() {
    let mut sheet = Sheet::new();
    let r1 = sheet.resistor(point(0, 1524), 90);
    let (from, to) = bus_through(&sheet, &r1);
    sheet.apply(pcbcraft_engine::DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
    assert!(sheet.net(&r1, "2").is_some());

    sheet.apply(pcbcraft_engine::MOVE_SYMBOL, json!({"symbol":r1,"x_nm":0,"y_nm":-1016 * MM / 100,"disconnect":true}));
    assert_eq!(sheet.net(&r1, "2"), None, "the pin left the wire");
    assert_eq!(sheet.net(&r1, "1"), None);

    sheet.apply(pcbcraft_engine::MOVE_SYMBOL, json!({"symbol":r1,"x_nm":0,"y_nm":1524 * MM / 100,"disconnect":true}));
    assert!(sheet.net(&r1, "2").is_some(), "moving back onto the wire reconnects");

    sheet.apply(pcbcraft_engine::MOVE_SYMBOL, json!({"symbol":r1,"x_nm":2540 * MM / 100,"y_nm":1524 * MM / 100}));
    assert!(sheet.net(&r1, "2").is_some(), "a plain move keeps its wire attached, as a drag does");
}

/// Two pin ends placed on the same point with `connect_pins` off stay apart until joined: `schematic.draw_wire`
/// joins them with a zero-length wire, which survives moving both parts together and goes
/// when one part is rotated away with `disconnect`.
#[test]
fn draw_wire_joins_touching_pin_ends() {
    let mut sheet = Sheet::new();
    let r1 = sheet.resistor(point(0, 0), 0);
    let r2 = sheet.resistor(point(1016, 0), 0);
    assert_eq!(sheet.pin(&r1, "2"), sheet.pin(&r2, "1"), "the fixture makes the pins touch");
    let pins = json!({"from":{"symbol":r1,"terminal":"2"},"to":{"symbol":r2,"terminal":"1"},"bends":[]});
    sheet.apply(pcbcraft_engine::DRAW_WIRE, pins.clone());
    let net = sheet.net(&r1, "2");
    assert!(net.is_some(), "draw_wire joins touching pins");
    assert_eq!(sheet.net(&r2, "1"), net);
    assert_eq!(sheet.net(&r1, "1"), None);
    assert_eq!(sheet.net(&r2, "2"), None);
    assert_eq!(sheet.wire_count(), 1);
    let error = sheet.run(pcbcraft_engine::DRAW_WIRE, pins).expect_err("already joined");
    assert!(error["content"][0]["text"].as_str().unwrap().contains("already connected"), "{error}");

    // Moving both parts together keeps the contact.
    let items = json!({"symbols":[r1, r2],"wires":[]});
    sheet.apply(pcbcraft_engine::MOVE_ITEMS, json!({"items":items,"dx_nm":2540 * MM / 100,"dy_nm":0}));
    assert_eq!(sheet.pin(&r1, "2"), sheet.pin(&r2, "1"));
    assert!(sheet.net(&r1, "2").is_some());
    assert_eq!(sheet.net(&r2, "1"), sheet.net(&r1, "2"));

    // Rotating R2 about its centre with disconnect takes its pin away and the contact with it.
    sheet.apply(pcbcraft_engine::MOVE_SYMBOL, json!({"symbol":r2,"x_nm":3556 * MM / 100,"y_nm":0,"rotation":90,"disconnect":true}));
    assert_eq!(sheet.net(&r1, "2"), None);
    assert_eq!(sheet.net(&r2, "1"), None);
    assert_eq!(sheet.wire_count(), 0, "no zero-length stub is left on the pin that stayed");
}

/// `schematic.draw_wire` joins a pin and the wire end on it when an earlier edit left them
/// apart; joining what is already joined is refused.
#[test]
fn draw_wire_joins_a_pin_to_the_wire_end_on_it() {
    // A wire leg broken away from a pin keeps its end on the pin; draw_wire rejoins them.
    let mut sheet = Sheet::new();
    let r1 = sheet.resistor(point(0, 0), 0);
    let pin = sheet.pin(&r1, "2");
    let end = json!({"x_nm": pin["x_nm"].as_i64().unwrap() + 2032 * MM / 100, "y_nm": pin["y_nm"]});
    let drawn = sheet.apply(pcbcraft_engine::DRAW_WIRE, json!({"from":pin,"to":end,"bends":[]}));
    let wire = drawn["project"]["schematic"]["wires"][0]["id"].clone();
    assert!(sheet.net(&r1, "2").is_some(), "a wire starting on a pin connects it");
    let target = json!({"from":{"symbol":r1,"terminal":"2"},"to":{"wire":wire,"at":pin},"bends":[]});
    let error = sheet.run(pcbcraft_engine::DRAW_WIRE, target.clone()).expect_err("already joined");
    assert!(error["content"][0]["text"].as_str().unwrap().contains("already"), "{error}");
    let middle = json!({"x_nm": pin["x_nm"].as_i64().unwrap() + 1016 * MM / 100, "y_nm": pin["y_nm"]});
    sheet.apply(pcbcraft_engine::BREAK_WIRE, json!({"wire":wire,"at":middle}));
    assert_eq!(sheet.net(&r1, "2"), None);
    sheet.apply(pcbcraft_engine::DRAW_WIRE, target);
    assert!(sheet.net(&r1, "2").is_some(), "draw_wire joins a pin to the wire end on it");
}

/// Three pin ends at one point, the middle one joined to the other two. Rotating that part
/// away with `disconnect` keeps the two pins that stay joined to each other.
#[test]
fn disconnecting_one_of_three_touching_pins_keeps_the_other_two_joined() {
    let mut sheet = Sheet::new();
    let a = sheet.resistor(point(0, 0), 0);
    let b = sheet.resistor(point(1016, 0), 0);
    let c = sheet.resistor(point(508, 508), 90);
    let at = sheet.pin(&a, "2");
    assert_eq!(sheet.pin(&b, "1"), at);
    let c_pin = ["1", "2"].into_iter().find(|number| sheet.pin(&c, number) == at).expect("C touches the point");
    for (other, terminal) in [(&b, "1"), (&c, c_pin)] {
        sheet.apply(pcbcraft_engine::DRAW_WIRE, json!({"from":{"symbol":a,"terminal":"2"},"to":{"symbol":other,"terminal":terminal},"bends":[]}));
    }
    assert!(sheet.net(&b, "1").is_some());
    assert_eq!(sheet.net(&c, c_pin), sheet.net(&b, "1"));

    sheet.apply(pcbcraft_engine::MOVE_SYMBOL, json!({"symbol":a,"x_nm":0,"y_nm":0,"rotation":90,"disconnect":true}));
    assert_eq!(sheet.net(&a, "2"), None, "the part that left is no longer on the contact");
    assert!(sheet.net(&b, "1").is_some(), "the pins that stayed are still joined");
    assert_eq!(sheet.net(&c, c_pin), sheet.net(&b, "1"));
}
