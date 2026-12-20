//! Aligning and distributing symbols through the shared session commands, on fixtures built
//! with the same commands a client uses: capacitors on a rail with T-junctions, a rail running
//! pin to pin through them, and the refusals and edge cases around them.
use super::{ALIGN_SYMBOLS, DISTRIBUTE_SYMBOLS};
use crate::{CONNECT_PINS, DRAW_WIRE, PLACE_SYMBOL, Project, Session, net_labels, schematic::Point};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

const G: i64 = crate::schematic::GRID_NM;

/// Run a command at the current revision and require it to succeed.
fn run(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_or_else(|error| panic!("{command} {params}: {error}"))
}

/// Run a command at the current revision and return its refusal.
fn refused(s: &mut Session, command: &str, mut params: Value) -> String {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap_err().to_string()
}

fn point(x_nm: i64, y_nm: i64) -> Value {
    json!({"x_nm": x_nm, "y_nm": y_nm})
}

/// A fresh project with one sheet.
fn session() -> Session {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name":"Arrange"})).unwrap();
    s
}

/// The newest symbol's ID.
fn newest(s: &Session) -> String {
    s.project().unwrap().symbols().last().unwrap().id()
}

/// Place a capacitor at a grid position with the given rotation in degrees.
fn capacitor(s: &mut Session, x: i64, y: i64, rotation: u16) -> String {
    run(s, PLACE_SYMBOL, json!({"definition":"capacitor","x_nm":x,"y_nm":y,"rotation":rotation,"connect_pins":false}));
    newest(s)
}

/// Place a ground power symbol, a one-pin naming marker.
fn ground(s: &mut Session, x: i64, y: i64) -> String {
    let definition = s.libraries.latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    run(
        s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":x,"y_nm":y}),
    );
    newest(s)
}

/// A symbol's terminals and pin positions, top (smallest y) first.
fn pins(project: &Project, symbol: &str) -> Vec<(String, Point)> {
    let symbol = project.symbol(symbol).unwrap();
    let mut pins: Vec<_> = symbol.terminals().into_iter().map(|t| t.number().to_owned()).zip(symbol.pins()).collect();
    pins.sort_by_key(|(_, at)| (at.y_nm, at.x_nm));
    pins
}

/// Hang a ground symbol below `cap`'s bottom pin on its own wire.
fn grounded(s: &mut Session, cap: &str) -> String {
    let (bottom, at) = pins(s.project().unwrap(), cap).pop().unwrap();
    let gnd = ground(s, at.x_nm, at.y_nm + 4 * G);
    let terminal = pins(s.project().unwrap(), &gnd)[0].0.clone();
    run(s, CONNECT_PINS, json!({"from":{"symbol":cap,"terminal":bottom},"to":{"symbol":gnd,"terminal":terminal}}));
    gnd
}

/// The wire whose drawn route passes through `at`.
fn wire_through(project: &Project, at: Point) -> String {
    project.wires().iter().find(|wire| crate::wire::path_contains_point(&project.wire_path(wire), at)).unwrap().id()
}

/// Four capacitors, alternately rotated 90 and 270 degrees, 4 grid steps apart, each tied to a
/// VCC rail by a vertical wire ending on a T-junction and grounded by a ground symbol. The rail
/// runs from a VCC label left of the first capacitor to a free end right of the last.
fn t_rail() -> (Session, Vec<String>, Vec<String>) {
    let mut s = session();
    let caps: Vec<_> = (0..4).map(|k| capacitor(&mut s, 4 * k * G, 0, if k % 2 == 0 { 90 } else { 270 })).collect();
    run(&mut s, DRAW_WIRE, json!({"from":point(-4 * G, -4 * G),"to":point(16 * G, -4 * G),"bends":[]}));
    run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":-4 * G,"y_nm":-4 * G}));
    let mut grounds = Vec::new();
    for cap in &caps {
        let (top, at) = pins(s.project().unwrap(), cap)[0].clone();
        let tee = Point { x_nm: at.x_nm, y_nm: -4 * G };
        let rail = wire_through(s.project().unwrap(), tee);
        run(&mut s, DRAW_WIRE, json!({"from":{"symbol":cap,"terminal":top},"to":{"wire":rail,"at":tee},"bends":[]}));
        grounds.push(grounded(&mut s, cap));
    }
    (s, caps, grounds)
}

/// Four capacitors, rotated 90 degrees, 4 grid steps apart, with a VCC rail running pin to pin
/// through their top pins from a labelled stub, and each grounded by a ground symbol.
fn through_rail() -> (Session, Vec<String>, Vec<String>) {
    let mut s = session();
    let caps: Vec<_> = (0..4).map(|k| capacitor(&mut s, 4 * k * G, 0, 90)).collect();
    let (top, at) = pins(s.project().unwrap(), &caps[0])[0].clone();
    run(&mut s, DRAW_WIRE, json!({"from":point(at.x_nm - 4 * G, at.y_nm),"to":{"symbol":caps[0],"terminal":top},"bends":[]}));
    run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":at.x_nm - 4 * G,"y_nm":at.y_nm}));
    for pair in caps.windows(2) {
        let from = pins(s.project().unwrap(), &pair[0])[0].0.clone();
        let to = pins(s.project().unwrap(), &pair[1])[0].0.clone();
        run(&mut s, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":from},"to":{"symbol":pair[1],"terminal":to}}));
    }
    let grounds = caps.iter().map(|cap| grounded(&mut s, cap)).collect();
    (s, caps, grounds)
}

/// Each net's pins and named anchors, as comparable text; junction identities are left out.
fn nets(project: &Project) -> BTreeSet<BTreeSet<String>> {
    let connectivity = project.connectivity();
    (0..connectivity.nets.len())
        .map(|index| {
            connectivity
                .endpoints(index)
                .filter(|end| !matches!(end, crate::schematic::WireEndpoint::Junction(_)))
                .map(|end| end.inspect().to_string())
                .collect::<BTreeSet<_>>()
        })
        .filter(|members| !members.is_empty())
        .collect()
}

/// Every drawn wire runs only horizontally and vertically.
fn assert_orthogonal(project: &Project) {
    for wire in project.wires() {
        let path = project.wire_path(wire);
        assert!(path.windows(2).all(|leg| leg[0].x_nm == leg[1].x_nm || leg[0].y_nm == leg[1].y_nm), "{}: {path:?}", wire.id());
    }
}

fn position(project: &Project, symbol: &str) -> Point {
    project.symbol(symbol).unwrap().position
}

/// The routes of the wires on `symbol`'s pin `terminal`.
fn pin_wire(project: &Project, symbol: &str, terminal: &str) -> Vec<Vec<Point>> {
    let symbol = project.symbol(symbol).unwrap();
    let pin = symbol.terminals().into_iter().find(|t| t.number() == terminal).unwrap();
    project
        .wires()
        .iter()
        .filter(|wire| wire.endpoints().contains(&crate::schematic::WireEndpoint::Terminal(pin)))
        .map(|wire| project.wire_path(wire))
        .collect()
}

/// Spreading capacitors on a rail with T-junctions from 4 to 8 grid steps keeps the first in
/// place, slides each junction along the rail with its straight pin wire, carries each ground
/// symbol along, and keeps the rail's free end beyond the last junction. Nets are unchanged,
/// every wire stays orthogonal, the dry run predicts the result without changing anything, and
/// one Undo and Redo step through the edit.
#[test]
fn t_junction_rail_spreads_with_junctions_sliding_and_grounds_following() {
    let (mut s, caps, grounds) = t_rail();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let params = json!({"symbols":caps,"axis":"x","pitch_nm":8 * G});
    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, DISTRIBUTE_SYMBOLS, dry)["arrangement"].clone();
    assert_eq!(s.revision(), revision, "a dry run changes nothing");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(plan["landings"], json!([]), "{plan}");
    assert_eq!(plan["landings_total"], 0, "{plan}");
    assert_eq!(plan["connectivity_changes"], json!([]), "{plan}");
    assert!(plan.get("refusal").is_none(), "{plan}");
    let planned: Vec<_> = plan["symbols"].as_array().unwrap().iter().map(|entry| entry["to"]["x_nm"].as_i64().unwrap()).collect();
    assert_eq!(planned, [0, 8 * G, 16 * G, 24 * G]);
    assert_eq!(plan["following"]["symbols"].as_array().unwrap().len(), 3, "the three moved capacitors' ground symbols follow: {plan}");

    run(&mut s, DISTRIBUTE_SYMBOLS, params);
    assert_eq!(s.revision(), revision + 1, "one edit");
    let after = s.snapshot().unwrap();
    for (k, cap) in caps.iter().enumerate() {
        let at = position(&after, cap);
        assert_eq!((at.x_nm, at.y_nm), (8 * k as i64 * G, 0));
        let (top, pin) = pins(&after, cap)[0].clone();
        assert_eq!(pin_wire(&after, cap, &top), [vec![pin, Point { x_nm: pin.x_nm, y_nm: -4 * G }]], "the pin wire stays straight");
        let moved = position(&after, &grounds[k]).x_nm - position(&before, &grounds[k]).x_nm;
        assert_eq!(moved, 4 * k as i64 * G, "the ground symbol moves with its capacitor");
    }
    let rail_end = after.wires().iter().flat_map(|wire| after.wire_path(wire)).filter(|p| p.y_nm == -4 * G).map(|p| p.x_nm).max();
    assert_eq!(rail_end, Some(28 * G), "the free end keeps its distance from the last junction");
    assert_orthogonal(&after);
    assert_eq!(nets(&after), nets(&before));

    s.execute("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &s.snapshot().unwrap());
    s.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().symbols(), after.symbols());
    assert_eq!(s.project().unwrap().wires(), after.wires());
}

/// Spreading capacitors on a rail that runs pin to pin through them stretches each rail
/// segment straight, keeps the labelled stub on the fixed first capacitor, and carries each
/// ground symbol along; nets are unchanged.
#[test]
fn pin_to_pin_rail_stretches_between_spread_capacitors() {
    let (mut s, caps, grounds) = through_rail();
    let before = s.snapshot().unwrap();
    run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":8 * G}));
    let after = s.snapshot().unwrap();
    for (k, pair) in caps.windows(2).enumerate() {
        let (_, left) = pins(&after, &pair[0])[0].clone();
        let (_, right) = pins(&after, &pair[1])[0].clone();
        assert_eq!(right.x_nm - left.x_nm, 8 * G, "pair {k}");
        let rail = after.wires().iter().map(|wire| after.wire_path(wire)).find(|path| path.contains(&left) && path.contains(&right));
        assert_eq!(rail.map(|path| path.len()), Some(2), "the rail between pair {k} stays one straight leg");
    }
    for (k, gnd) in grounds.iter().enumerate() {
        assert_eq!(position(&after, gnd).x_nm - position(&before, gnd).x_nm, 4 * k as i64 * G);
    }
    assert_orthogonal(&after);
    assert_eq!(nets(&after), nets(&before));
}

/// Aligning on Y to an explicit coordinate lowers two capacitors of a pin-to-pin rail into a
/// new row in one edit; the rail between them keeps its shape, the rail to the unmoved ones
/// bends orthogonally, and nets are unchanged.
#[test]
fn align_moves_every_symbol_onto_the_anchor_coordinate() {
    let (mut s, caps, _) = through_rail();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    run(&mut s, ALIGN_SYMBOLS, json!({"symbols":caps[2..],"axis":"y","at_nm":4 * G,"allow_connectivity_change":false}));
    assert_eq!(s.revision(), revision + 1);
    let after = s.snapshot().unwrap();
    assert_eq!(position(&after, &caps[2]).y_nm, 4 * G);
    assert_eq!(position(&after, &caps[3]).y_nm, 4 * G);
    assert_eq!(position(&after, &caps[0]), position(&before, &caps[0]), "unlisted symbols stay");
    assert_orthogonal(&after);
    assert_eq!(nets(&after), nets(&before));
}

/// One symbol: align moves it to an explicit coordinate with its ground stub; the default
/// anchor (itself) is a no-op; distributing one symbol is refused.
#[test]
fn one_symbol_aligns_to_a_coordinate_and_cannot_be_distributed() {
    let mut s = session();
    let cap = capacitor(&mut s, 0, 0, 90);
    let gnd = grounded(&mut s, &cap);
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    run(&mut s, ALIGN_SYMBOLS, json!({"symbols":[cap],"axis":"x"}));
    assert_eq!(s.revision(), revision, "aligning a symbol to itself changes nothing");
    run(&mut s, ALIGN_SYMBOLS, json!({"symbols":[cap],"axis":"x","at_nm":10 * G}));
    let after = s.snapshot().unwrap();
    assert_eq!(position(&after, &cap).x_nm, 10 * G);
    assert_eq!(position(&after, &gnd).x_nm - position(&before, &gnd).x_nm, 10 * G);
    assert_eq!(nets(&after), nets(&before));
    let error = refused(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":[cap],"axis":"x","pitch_nm":4 * G}));
    assert!(error.contains("at least 2"), "{error}");
    let error = refused(&mut s, ALIGN_SYMBOLS, json!({"symbols":[cap],"axis":"x","at_nm":G / 2}));
    assert!(error.contains("grid"), "{error}");
    let error = refused(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":[cap, cap],"axis":"x"}));
    assert!(!error.is_empty());
}

/// Two symbols at the same position spread in request order: the first listed stays.
#[test]
fn coincident_symbols_spread_in_request_order() {
    for first in [0, 1] {
        let mut s = session();
        let caps = [capacitor(&mut s, 0, 0, 0), capacitor(&mut s, 0, 0, 0)];
        let order = [caps[first].clone(), caps[1 - first].clone()];
        run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":order,"axis":"x","pitch_nm":8 * G}));
        let project = s.project().unwrap();
        assert_eq!(position(project, &order[0]).x_nm, 0);
        assert_eq!(position(project, &order[1]).x_nm, 8 * G);
    }
}

/// Symbols on another sheet are refused by name, and nothing changes.
#[test]
fn symbols_on_another_sheet_are_refused() {
    let mut s = session();
    let here = capacitor(&mut s, 0, 0, 0);
    run(&mut s, crate::sheets::CREATE_SHEET, json!({"name":"Second"}));
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target.sheet).collect();
    run(&mut s, PLACE_SYMBOL, json!({"sheet":sheets[1],"definition":"capacitor","x_nm":8 * G,"y_nm":4 * G}));
    let there = s.project().unwrap().for_sheet(s.project().unwrap().sheets().nth(1).unwrap().target).unwrap().symbols()[0].id();
    let before = s.snapshot().unwrap();
    let error = refused(&mut s, ALIGN_SYMBOLS, json!({"sheet":sheets[0],"symbols":[here, there],"axis":"y"}));
    assert!(error.contains("another sheet"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A pin landing on another net's wire is reported by the dry run with the join it causes,
/// refused without `allow_connectivity_change`, and joined when it is given.
#[test]
fn landing_on_another_net_is_reported_and_refused_unless_allowed() {
    let mut s = session();
    let cap = capacitor(&mut s, 0, 0, 0);
    run(&mut s, DRAW_WIRE, json!({"from":point(10 * G, -4 * G),"to":point(10 * G, 4 * G),"bends":[]}));
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":10 * G,"y_nm":-4 * G}));
    let wire = s.project().unwrap().wires()[0].id();
    let params = json!({"symbols":[cap],"axis":"x","at_nm":8 * G});
    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, ALIGN_SYMBOLS, dry)["arrangement"].clone();
    let landings = plan["landings"].as_array().unwrap();
    assert_eq!(landings.len(), 1, "{plan}");
    assert_eq!(plan["landings_total"], 1, "{plan}");
    assert_eq!(landings[0]["on"], json!({"wire": wire}));
    assert_eq!(landings[0]["at"], point(10 * G, 0));
    let changes = plan["connectivity_changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{plan}");
    assert_eq!(changes[0]["change"], "joined");
    assert!(changes[0]["from"].as_array().unwrap().contains(&json!("SIG")), "{plan}");

    let before = s.snapshot().unwrap();
    let error = refused(&mut s, ALIGN_SYMBOLS, params.clone());
    assert!(error.contains("connectivity") && error.contains("joins"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "a refusal changes nothing");

    let mut allowed = params;
    allowed["allow_connectivity_change"] = json!(true);
    run(&mut s, ALIGN_SYMBOLS, allowed);
    let project = s.project().unwrap();
    let pin = project.symbol(&cap).unwrap().terminals()[1];
    let net = project.connectivity().net_index_for(pin).expect("the landed pin joined a net");
    assert_eq!(project.connectivity().net_name(net), "SIG");
}

/// Distributing without pitch or span spreads the row evenly over its current extent on the
/// grid; `anchor: max` keeps the last symbol in place; span and center agree with it.
#[test]
fn distribution_keeps_the_extent_or_the_chosen_anchor() {
    let mut s = session();
    let caps: Vec<_> = [0, 2, 12].into_iter().map(|x| capacitor(&mut s, x * G, 0, 90)).collect();
    run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x"}));
    let xs = |s: &Session| caps.iter().map(|cap| position(s.project().unwrap(), cap).x_nm / G).collect::<Vec<_>>();
    assert_eq!(xs(&s), [0, 6, 12]);
    run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":4 * G,"anchor":"max"}));
    assert_eq!(xs(&s), [4, 8, 12]);
    run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","span_nm":12 * G,"anchor":"center"}));
    assert_eq!(xs(&s), [2, 8, 14]);
    let error = refused(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":G + 1}));
    assert!(error.contains("grid"), "{error}");
    let error = refused(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":4 * G,"span_nm":8 * G}));
    assert!(error.contains("not both"), "{error}");
}

/// `last` uses the request order, and `center` snaps the middle of the selection to the grid.
#[test]
fn align_anchors_pick_the_target_coordinate() {
    for (anchor, expected) in [("last", 3), ("first", 8), ("min", 0), ("max", 8), ("center", 4)] {
        let mut s = session();
        let caps: Vec<_> = [(0, 0), (6, 3), (13, 8)].into_iter().map(|(x, y)| capacitor(&mut s, x * G, y * G, 0)).collect();
        run(&mut s, ALIGN_SYMBOLS, json!({"symbols":[caps[2], caps[0], caps[1]],"axis":"y","anchor":anchor}));
        let ys: Vec<_> = caps.iter().map(|cap| position(s.project().unwrap(), cap).y_nm / G).collect();
        assert_eq!(ys, [expected; 3], "{anchor}");
        let xs: Vec<_> = caps.iter().map(|cap| position(s.project().unwrap(), cap).x_nm / G).collect();
        assert_eq!(xs, [0, 6, 13], "{anchor}: symbols move only along the axis");
    }
}

/// Distributing symbols with off-grid origins keeps the anchor symbol where it is and puts
/// every other symbol on the grid.
#[test]
fn distribution_rounds_the_other_targets_to_the_grid() {
    let mut s = session();
    let caps: Vec<_> = [1, 2 * G + 1, 6 * G + 1].into_iter().map(|x| capacitor(&mut s, x, 0, 90)).collect();
    run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x"}));
    let xs: Vec<_> = caps.iter().map(|cap| position(s.project().unwrap(), cap).x_nm).collect();
    assert_eq!(xs, [1, 3 * G, 6 * G]);
}

/// Rounding beside an off-grid anchor never swaps two symbols, for either fixed end.
#[test]
fn rounding_beside_an_off_grid_anchor_keeps_the_order() {
    for (anchor, origins) in [("min", [1, 2]), ("max", [-2, -1])] {
        let mut s = session();
        let caps: Vec<_> = origins.iter().enumerate().map(|(k, &x)| capacitor(&mut s, x, 10 * G * k as i64, 90)).collect();
        run(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","anchor":anchor}));
        let xs: Vec<_> = caps.iter().map(|cap| position(s.project().unwrap(), cap).x_nm).collect();
        assert!(xs[0] <= xs[1], "{anchor}: {xs:?}");
        let moved = if anchor == "min" { xs[1] } else { xs[0] };
        assert_eq!(moved.rem_euclid(G), 0, "{anchor}: the other symbol lands on the grid: {xs:?}");
    }
}

/// A selected ground symbol that the alignment does not move keeps its place instead of being
/// carried along by the capacitor wired to it; the wire between them stretches.
#[test]
fn a_selected_power_symbol_that_stays_is_not_carried_along() {
    let mut s = session();
    let cap = capacitor(&mut s, 0, 0, 90);
    let (bottom, at) = pins(s.project().unwrap(), &cap).pop().unwrap();
    let gnd = ground(&mut s, at.x_nm + 4 * G, at.y_nm + 4 * G);
    let terminal = pins(s.project().unwrap(), &gnd)[0].0.clone();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":cap,"terminal":bottom},"to":{"symbol":gnd,"terminal":terminal}}));
    let before = s.snapshot().unwrap();
    let params = json!({"symbols":[gnd, cap],"axis":"x"});
    let mut dry = params.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, ALIGN_SYMBOLS, dry)["arrangement"].clone();
    assert_eq!(plan["following"]["symbols"], json!([]), "{plan}");
    run(&mut s, ALIGN_SYMBOLS, params);
    let after = s.snapshot().unwrap();
    assert_eq!(position(&after, &gnd), position(&before, &gnd), "the selected ground symbol stays");
    assert_eq!(position(&after, &cap).x_nm, position(&before, &gnd).x_nm);
    assert_eq!(nets(&after), nets(&before));
}

/// A label on a pin that a pin-to-pin rail runs through moves with the pin when the rail
/// moves with it.
#[test]
fn a_label_on_a_pin_moves_with_the_rail_through_it() {
    let (mut s, caps, _) = through_rail();
    let (_, at) = pins(s.project().unwrap(), &caps[1])[0].clone();
    run(&mut s, net_labels::ADD, json!({"name":"VCC","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label = s.project().unwrap().net_labels().iter().find(|label| label.at == at).unwrap().id;
    let before = s.snapshot().unwrap();
    run(&mut s, ALIGN_SYMBOLS, json!({"symbols":caps,"axis":"y","at_nm":4 * G}));
    let after = s.snapshot().unwrap();
    let moved = after.net_labels().iter().find(|candidate| candidate.id == label).unwrap().at;
    assert_eq!(moved, Point { x_nm: at.x_nm, y_nm: at.y_nm + 4 * G });
    assert_eq!(nets(&after), nets(&before));
}

/// A tail that comes to run across a stationary label joins it: the dry run reports the
/// change and the default commit refuses it. A tail that stops short changes nothing.
#[test]
fn a_tail_running_across_a_label_is_a_connectivity_change() {
    let mut s = session();
    let cap = capacitor(&mut s, 0, 0, 90);
    let (bottom, at) = pins(s.project().unwrap(), &cap).pop().unwrap();
    run(&mut s, DRAW_WIRE, json!({"from":{"symbol":cap,"terminal":bottom},"to":point(at.x_nm + 6 * G, at.y_nm),"bends":[]}));
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":at.x_nm + 8 * G,"y_nm":at.y_nm}));
    let short = json!({"symbols":[cap],"axis":"x","at_nm":G});
    let mut dry = short.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, ALIGN_SYMBOLS, dry)["arrangement"].clone();
    assert_eq!(plan["connectivity_changes"], json!([]), "{plan}");

    let across = json!({"symbols":[cap],"axis":"x","at_nm":4 * G});
    let mut dry = across.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, ALIGN_SYMBOLS, dry)["arrangement"].clone();
    assert!(!plan["connectivity_changes"].as_array().unwrap().is_empty(), "{plan}");
    let before = s.snapshot().unwrap();
    let error = refused(&mut s, ALIGN_SYMBOLS, across);
    assert!(error.contains("connectivity"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "a refusal changes nothing");

    run(&mut s, ALIGN_SYMBOLS, short);
    assert_eq!(position(s.project().unwrap(), &cap).x_nm, G);
}

/// A stretched pin-to-pin wire whose new middle leg runs through another net's label is
/// refused by default, and joined when the caller passes `allow_connectivity_change`.
#[test]
fn a_stretched_wire_through_a_label_joins_with_consent() {
    let mut s = session();
    let a = capacitor(&mut s, 0, 0, 0);
    let b = capacitor(&mut s, 10 * G, 0, 0);
    let from = pins(s.project().unwrap(), &a)[1].0.clone();
    let to = pins(s.project().unwrap(), &b)[0].0.clone();
    run(&mut s, CONNECT_PINS, json!({"from":{"symbol":a,"terminal":from},"to":{"symbol":b,"terminal":to}}));
    run(&mut s, net_labels::ADD, json!({"name":"SIG","style":"local","x_nm":5 * G,"y_nm":2 * G}));
    let params = json!({"symbols":[b],"axis":"y","at_nm":4 * G});
    let error = refused(&mut s, ALIGN_SYMBOLS, params.clone());
    assert!(error.contains("SIG"), "{error}");

    let mut allowed = params;
    allowed["allow_connectivity_change"] = json!(true);
    let mut dry = allowed.clone();
    dry["dry_run"] = json!(true);
    let plan = run(&mut s, ALIGN_SYMBOLS, dry)["arrangement"].clone();
    assert!(plan.get("refusal").is_none(), "{plan}");
    assert!(!plan["connectivity_changes"].as_array().unwrap().is_empty(), "{plan}");
    run(&mut s, ALIGN_SYMBOLS, allowed);
    assert_eq!(position(s.project().unwrap(), &b).y_nm, 4 * G);
}

/// `grid_nm` sets the arrangement grid: on 25 mil a center halfway between two 50 mil lines
/// stays put, an even spread lands on 25 mil steps, and a 25 mil `at_nm` or pitch is accepted.
/// Without it the 1.27 mm grid applies; a value outside the editor's grid range is refused.
#[test]
fn a_finer_grid_keeps_centers_and_pitches_between_50_mil_lines() {
    let half = G / 2;
    let mut s = session();
    let caps = [capacitor(&mut s, 0, 0, 0), capacitor(&mut s, 4 * G, G, 0), capacitor(&mut s, 8 * G, 0, 0)];
    let preview = |s: &mut Session, command: &str, mut params: Value| -> Vec<Point> {
        params["dry_run"] = json!(true);
        let reply = run(s, command, params);
        assert_eq!(reply["dry_run"], true);
        reply["arrangement"]["symbols"].as_array().unwrap().iter().map(|row| serde_json::from_value(row["to"].clone()).unwrap()).collect()
    };
    let pair = json!([caps[0], caps[1]]);
    let center = |grid: Option<i64>| {
        let mut params = json!({"symbols":pair,"axis":"y","anchor":"center"});
        if let Some(grid) = grid {
            params["grid_nm"] = json!(grid);
        }
        params
    };
    assert_eq!(preview(&mut s, ALIGN_SYMBOLS, center(None))[0].y_nm, G, "the default grid rounds the center up");
    assert_eq!(preview(&mut s, ALIGN_SYMBOLS, center(Some(half)))[0].y_nm, half);

    let spread = preview(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","span_nm":5 * G,"grid_nm":half}));
    assert_eq!(spread.iter().map(|at| at.x_nm).collect::<Vec<_>>(), [0, 5 * half, 10 * half]);
    let pitched = preview(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":half,"grid_nm":half}));
    assert_eq!(pitched.iter().map(|at| at.x_nm).collect::<Vec<_>>(), [0, half, 2 * half]);
    let error = refused(&mut s, DISTRIBUTE_SYMBOLS, json!({"symbols":caps,"axis":"x","pitch_nm":half}));
    assert!(error.contains("1270000 nm arrangement grid"), "{error}");

    let revision = s.revision();
    run(&mut s, ALIGN_SYMBOLS, json!({"symbols":[caps[0]],"axis":"x","at_nm":half,"grid_nm":half}));
    assert_eq!(s.revision(), revision + 1);
    assert_eq!(position(s.project().unwrap(), &caps[0]).x_nm, half);
    for grid in [0, 9_999, 25_400_001] {
        let error = refused(&mut s, ALIGN_SYMBOLS, json!({"symbols":[caps[0]],"axis":"x","grid_nm":grid}));
        assert!(error.contains("grid_nm"), "{error}");
    }
}
