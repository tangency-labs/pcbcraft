//! Bus selection by name: ordered board connections, strict bus boundary, member statuses,
//! cross-sheet ambiguity, label lookup, ratsnest errors and read-only guarantees.

use super::*;
use crate::{
    ADD_TRACKS, INITIALIZE_BOARD_SETUP, PLACE_RESISTOR, ROUTE_BUNDLE, SessionScope,
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
        track::tests::{copper_layers, view},
        update::INITIALIZE_BASELINE,
    },
    buses,
    error_codes::ErrorCode,
    net_labels,
    schematic::{GRID_NM as G, Terminal},
    sheets,
};
use std::sync::Arc;

const MM: i64 = 1_000_000;

struct BusFixture {
    s: Session,
    sheet: SheetTarget,
    board: Uuid,
    bus_label_id: String,
    layers: Vec<Uuid>,
    /// `(left_footprint_id, right_footprint_id)` for each named net: D0..D7, D10, DATA0, CLK.
    pairs: BTreeMap<String, (String, String)>,
}

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
}

fn attach_label(s: &mut Session, sheet: SheetTarget, pin: Terminal, name: &str, style: &str) -> String {
    let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(pin).unwrap();
    apply(s, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// Build an accepted board with a drawn bus labelled `D[0..7]`, 8 member nets `D0..D7` each
/// joining a left-column resistor pad 2 to a right-column resistor pad 1, plus outside nets
/// `D10`, `DATA0` and `CLK` between matching resistor pairs on the same board.
fn bus_fixture() -> BusFixture {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let sheet = s.project().unwrap().sheet_target();

    let net_names: Vec<String> = (0..8).map(|i| format!("D{i}")).chain(["D10", "DATA0", "CLK"].into_iter().map(str::to_owned)).collect();
    let definition = basic_components("resistor-0402").unwrap();
    let pitch = 1_200_000_i64;

    let mut pairs = BTreeMap::new();
    for (row, name) in net_names.iter().enumerate() {
        let y_sch = (row as i64) * 10 * G;
        apply(&mut s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":0,"y_nm":y_sch}));
        let left_sym = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().clone();
        apply(&mut s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":20 * G,"y_nm":y_sch}));
        let right_sym = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().clone();

        attach_label(&mut s, sheet, left_sym.terminals()[1], name, "local");
        attach_label(&mut s, sheet, right_sym.terminals()[0], name, "local");

        let y_board = 5 * MM + (row as i64) * pitch;
        let place = |s: &mut Session, component: u64, x_nm: i64| -> String {
            let cid = format!("component-{component}");
            apply(
                s,
                ASSIGN_FOOTPRINT,
                json!({"component":cid,"library":definition.library,"definition":definition.id,
                    "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"}}),
            );
            apply(s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":cid,"x_nm":x_nm,"y_nm":y_board}));
            view(s).footprints().find(|fp| fp.position == Point { x_nm, y_nm: y_board }).unwrap().id
        };
        let left_fp = place(&mut s, left_sym.component, 5 * MM);
        let right_fp = place(&mut s, right_sym.component, 25 * MM);
        pairs.insert(name.clone(), (left_fp, right_fp));
    }

    // Draw a schematic bus and attach the `D[0..7]` bus label to it.
    apply(&mut s, buses::DRAW, json!({"sheet":sheet.id(),"points":[{"x_nm":0,"y_nm":-20 * G},{"x_nm":20 * G,"y_nm":-20 * G}]}));
    apply(&mut s, net_labels::ADD, json!({"sheet":sheet.id(),"name":"D[0..7]","style":"bus","x_nm":0,"y_nm":-20 * G}));
    let bus_label_id = s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id();

    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    apply(&mut s, INITIALIZE_BASELINE, json!({}));

    let board = s.project().unwrap().board_target().unwrap().board;
    let layers = copper_layers(&s);
    BusFixture { s, sheet, board, bus_label_id, layers, pairs }
}

/// Schematic bus `D[0..7]` selects its 8 connections in written order; orienting each airwire
/// and projecting `{footprint, pad}` (dropping `at`) feeds `pcb.route_bundle`, whereas raw
/// endpoints with `at` are rejected by `pcb.route_bundle`.
#[test]
fn bus_name_selects_its_eight_connections_in_order() {
    let mut f = bus_fixture();
    let reply = f.s.execute(RESOLVE_BUS, &json!({"board":f.board,"bus":{"name":"D[0..7]"}})).unwrap();

    assert_eq!(reply["board"], json!(f.board));
    assert_eq!(reply["revision"], json!(f.s.revision()));
    assert_eq!(reply["bus"], json!({"name":"D[0..7]","sheet":f.sheet.id(),"label":f.bus_label_id}));
    assert_eq!(reply["connection_count"], json!(8));

    let members = reply["members"].as_array().unwrap();
    assert_eq!(members.len(), 8);
    let mut starts = Vec::with_capacity(8);
    let mut ends = Vec::with_capacity(8);
    for (i, member) in members.iter().enumerate() {
        let expected_name = format!("D{i}");
        let (left_fp, right_fp) = &f.pairs[&expected_name];
        assert_eq!(member["name"], json!(expected_name));
        assert_eq!(member["schematic_net"], json!(expected_name));
        assert!(member["board_net"].as_u64().is_some());
        assert_eq!(member["status"], json!("matched"));

        let connections = member["connections"].as_array().unwrap();
        assert_eq!(connections.len(), 1, "{expected_name}");
        let from = &connections[0]["from"];
        let to = &connections[0]["to"];
        let endpoints: BTreeSet<(&str, &str)> =
            [(from["footprint"].as_str().unwrap(), from["pad"].as_str().unwrap()), (to["footprint"].as_str().unwrap(), to["pad"].as_str().unwrap())]
                .into_iter()
                .collect();
        assert_eq!(endpoints, BTreeSet::from([(left_fp.as_str(), "2"), (right_fp.as_str(), "1")]));
        assert!(from["at"]["x_nm"].is_i64() && from["at"]["y_nm"].is_i64());
        assert!(to["at"]["x_nm"].is_i64() && to["at"]["y_nm"].is_i64());

        let pads = member["pads"].as_array().unwrap();
        assert_eq!(pads, &vec![json!({"footprint":left_fp,"pad":"2"}), json!({"footprint":right_fp,"pad":"1"})]);
        // Orient each airwire consistently (left start column -> right far column) using its
        // coordinates and project to `{footprint, pad}` (dropping `at`, which `pcb.route_bundle`
        // rejects on pad joints).
        let (start, end) = if from["at"]["x_nm"].as_i64() <= to["at"]["x_nm"].as_i64() { (from, to) } else { (to, from) };
        assert_eq!(start["footprint"].as_str(), Some(left_fp.as_str()));
        assert_eq!(end["footprint"].as_str(), Some(right_fp.as_str()));
        starts.push(json!({"footprint":start["footprint"],"pad":start["pad"]}));
        ends.push(json!({"footprint":end["footprint"],"pad":end["pad"]}));
    }

    // Feed the oriented `{footprint, pad}` projections into `pcb.route_bundle` (dry run).
    let route_params = json!({
        "board": f.board,
        "layer": f.layers[0],
        "starts": starts,
        "ends": ends,
        "centerline": [
            {"x_nm": 10 * MM, "y_nm": 9_200_000},
            {"x_nm": 20 * MM, "y_nm": 9_200_000}
        ],
        "width_nm": 200_000,
        "gap_nm": 200_000,
        "dry_run": true,
        "expected_revision": f.s.revision(),
    });
    let bundle = f.s.execute(ROUTE_BUNDLE, &route_params).unwrap();
    assert_eq!(bundle["route_bundle"]["nets"].as_array().unwrap().len(), 8);

    // Raw endpoints (still carrying `at`) are rejected by `pcb.route_bundle`.
    let mut raw_params = route_params;
    raw_params["starts"] = json!(members.iter().map(|m| &m["connections"][0]["from"]).collect::<Vec<_>>());
    raw_params["ends"] = json!(members.iter().map(|m| &m["connections"][0]["to"]).collect::<Vec<_>>());
    assert_eq!(f.s.execute(ROUTE_BUNDLE, &raw_params).unwrap_err().code(), ErrorCode::InvalidParams);
}

/// Nets outside the bus (`D10`, `DATA0`, `CLK`) never appear in members, connections or pads.
#[test]
fn a_net_outside_the_bus_is_not_selected() {
    let mut f = bus_fixture();
    let reply = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]"}})).unwrap();
    let members = reply["members"].as_array().unwrap();
    let names: Vec<&str> = members.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"]);

    let outside_fps: BTreeSet<&str> = ["D10", "DATA0", "CLK"]
        .into_iter()
        .flat_map(|net| {
            let (l, r) = &f.pairs[net];
            [l.as_str(), r.as_str()]
        })
        .collect();
    for member in members {
        assert!(!["D10", "DATA0", "CLK"].contains(&member["schematic_net"].as_str().unwrap_or("")));
        for conn in member["connections"].as_array().unwrap() {
            assert!(!outside_fps.contains(conn["from"]["footprint"].as_str().unwrap()));
            assert!(!outside_fps.contains(conn["to"]["footprint"].as_str().unwrap()));
        }
        for pad in member["pads"].as_array().unwrap() {
            assert!(!outside_fps.contains(pad["footprint"].as_str().unwrap()));
        }
    }
}

/// A descending bus `D[7..0]` keeps its written descending order.
#[test]
fn descending_bus_keeps_written_order() {
    let mut f = bus_fixture();
    apply(&mut f.s, net_labels::SET, json!({"sheet":f.sheet.id(),"id":f.bus_label_id,"name":"D[7..0]","style":"bus","x_nm":0,"y_nm":-20 * G}));
    let reply = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[7..0]"}})).unwrap();
    let names: Vec<&str> = reply["members"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["D7", "D6", "D5", "D4", "D3", "D2", "D1", "D0"]);
    assert_eq!(reply["connection_count"], json!(8));
}

/// A fully routed member reports `connections: []`, stays `matched`, and keeps its pads.
#[test]
fn routed_member_reports_no_connections() {
    let mut f = bus_fixture();
    let before = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]"}})).unwrap();
    let d0_conn = &before["members"][0]["connections"][0];
    let from = &d0_conn["from"]["at"];
    let to = &d0_conn["to"]["at"];
    apply(&mut f.s, ADD_TRACKS, json!({"board":f.board,"layer":f.layers[0],"width_nm":200_000,"points":[from, to]}));

    let after = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]"}})).unwrap();
    assert_eq!(after["connection_count"], json!(7));
    let d0 = &after["members"][0];
    assert_eq!(d0["name"], json!("D0"));
    assert_eq!(d0["status"], json!("matched"));
    assert_eq!(d0["connections"], json!([]));
    assert_eq!(d0["pads"].as_array().unwrap().len(), 2);
}

/// Members without a matched board counterpart are listed with explicit status and never dropped:
/// - `no_net` when no same-sheet contact names that member;
/// - `pending_update` when a schematic net was edited after the accepted board update;
/// - `unavailable` when a schematic net has no board-eligible terminal.
#[test]
fn member_without_board_counterpart_is_listed_with_status() {
    let mut f = bus_fixture();
    // Place an isolated net label `D8` in free space (schematic net with zero board-eligible terminals -> unavailable).
    apply(&mut f.s, net_labels::ADD, json!({"sheet":f.sheet.id(),"name":"D8","style":"local","x_nm":0,"y_nm":-30 * G}));
    // Add a new resistor pair labelled `D9` AFTER `INITIALIZE_BASELINE` (needs board update -> pending_update).
    apply(&mut f.s, PLACE_RESISTOR, json!({"sheet":f.sheet.id(),"x_nm":0,"y_nm":150 * G}));
    let sym_a = f.s.project().unwrap().for_sheet(f.sheet).unwrap().symbols().last().unwrap().clone();
    apply(&mut f.s, PLACE_RESISTOR, json!({"sheet":f.sheet.id(),"x_nm":20 * G,"y_nm":150 * G}));
    let sym_b = f.s.project().unwrap().for_sheet(f.sheet).unwrap().symbols().last().unwrap().clone();
    attach_label(&mut f.s, f.sheet, sym_a.terminals()[1], "D9", "local");
    attach_label(&mut f.s, f.sheet, sym_b.terminals()[0], "D9", "local");
    // Leave `D11` completely unlabelled on the schematic (`no_net`), and widen bus to `D[7..11]`.
    apply(&mut f.s, net_labels::SET, json!({"sheet":f.sheet.id(),"id":f.bus_label_id,"name":"D[7..11]","style":"bus","x_nm":0,"y_nm":-20 * G}));

    let reply = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[7..11]"}})).unwrap();
    let members = reply["members"].as_array().unwrap();
    assert_eq!(members.len(), 5);

    // D7: matched
    assert_eq!((&members[0]["name"], &members[0]["status"]), (&json!("D7"), &json!("matched")));
    assert_eq!(members[0]["connections"].as_array().unwrap().len(), 1);
    // D8: isolated label in free space -> no_net or unavailable; check exact correspondence behavior.
    // Note: an isolated label has a schematic net with 0 terminals; `includes_schematic_net(0, true, ..)` is false -> `unavailable`.
    assert_eq!((&members[1]["name"], &members[1]["status"]), (&json!("D8"), &json!("unavailable")));
    assert_eq!(members[1]["schematic_net"], json!("D8"));
    assert!(members[1]["board_net"].is_null());
    assert_eq!(members[1]["connections"], json!([]));
    assert_eq!(members[1]["pads"], json!([]));
    // D9: new schematic net with two board-eligible pins not yet accepted -> pending_update
    assert_eq!((&members[2]["name"], &members[2]["status"]), (&json!("D9"), &json!("pending_update")));
    assert_eq!(members[2]["schematic_net"], json!("D9"));
    assert!(members[2]["board_net"].is_null());
    assert_eq!(members[2]["connections"], json!([]));
    assert_eq!(members[2]["pads"], json!([]));
    // D10: already in baseline -> matched
    assert_eq!((&members[3]["name"], &members[3]["status"]), (&json!("D10"), &json!("matched")));
    assert_eq!(members[3]["connections"].as_array().unwrap().len(), 1);
    // D11: never labelled -> no_net
    assert_eq!((&members[4]["name"], &members[4]["status"]), (&json!("D11"), &json!("no_net")));
    assert!(members[4]["schematic_net"].is_null());
    assert!(members[4]["board_net"].is_null());
    assert_eq!(members[4]["connections"], json!([]));
    assert_eq!(members[4]["pads"], json!([]));

    assert_eq!(reply["connection_count"], json!(2));
}

/// If the same bus name exists on two sheets and `sheet` is omitted, refuse and name both sheets;
/// passing `sheet` disambiguates cleanly.
#[test]
fn ambiguous_bus_name_on_two_sheets_requires_sheet() {
    let mut f = bus_fixture();
    apply(&mut f.s, sheets::CREATE_SHEET, json!({"name":"Aux"}));
    let aux = f.s.project().unwrap().sheets().find(|sheet| sheet.target != f.sheet).unwrap().target;
    apply(&mut f.s, net_labels::ADD, json!({"sheet":aux.id(),"name":"D[0..7]","style":"bus","x_nm":0,"y_nm":-20 * G}));

    let error = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]"}})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidParams);
    let text = error.to_string();
    assert!(text.contains("D[0..7]") && text.contains("Aux") && text.contains("give `sheet`"), "{text}");

    let main_reply = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]","sheet":f.sheet.id()}})).unwrap();
    assert_eq!(main_reply["bus"]["sheet"], json!(f.sheet.id()));
    assert_eq!(main_reply["connection_count"], json!(8));

    let aux_reply = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"D[0..7]","sheet":aux.id()}})).unwrap();
    assert_eq!(aux_reply["bus"]["sheet"], json!(aux.id()));
    assert_eq!(aux_reply["connection_count"], json!(0));
    assert!(aux_reply["members"].as_array().unwrap().iter().all(|m| m["status"] == json!("no_net")));
}

/// A local or global label spelled like a bus is not a bus: lookup by name returns `NotFound`
/// and lookup by `(sheet, label)` returns `InvalidParams`.
#[test]
fn non_bus_label_named_like_a_bus_is_not_found() {
    let mut f = bus_fixture();
    apply(&mut f.s, net_labels::ADD, json!({"sheet":f.sheet.id(),"name":"Q[0..3]","style":"local","x_nm":0,"y_nm":-40 * G}));
    let local_id = f.s.project().unwrap().for_sheet(f.sheet).unwrap().net_labels().last().unwrap().object_id();

    let by_name = f.s.execute(RESOLVE_BUS, &json!({"bus":{"name":"Q[0..3]"}})).unwrap_err();
    assert_eq!(by_name.code(), ErrorCode::NotFound);

    let by_label = f.s.execute(RESOLVE_BUS, &json!({"bus":{"sheet":f.sheet.id(),"label":local_id}})).unwrap_err();
    assert_eq!(by_label.code(), ErrorCode::InvalidParams);

    // Valid lookup by `(sheet, label)` for the real bus succeeds.
    let ok = f.s.execute(RESOLVE_BUS, &json!({"bus":{"sheet":f.sheet.id(),"label":f.bus_label_id}})).unwrap();
    assert_eq!(ok["bus"]["name"], json!("D[0..7]"));
    assert_eq!(ok["connection_count"], json!(8));
}

/// Missing accepted connectivity propagates the ratsnest error as `Unavailable`.
#[test]
fn ratsnest_errors_propagate_as_unavailable() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, net_labels::ADD, json!({"sheet":sheet.id(),"name":"A[0..1]","style":"bus","x_nm":0,"y_nm":0}));

    let error = s.execute(RESOLVE_BUS, &json!({"bus":{"name":"A[0..1]"}})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(error.to_string().contains("no accepted connectivity"), "{error}");
}

/// The command is read-only: it leaves revision and snapshot untouched, works under
/// `SessionScope::ReadOnly`, and enforces optional `expected_revision`.
#[test]
fn resolve_bus_connections_is_read_only_and_checks_revision() {
    let mut f = bus_fixture();
    assert!(crate::is_read_command(RESOLVE_BUS));
    let before = f.s.snapshot().unwrap();
    let revision = f.s.revision();

    let params = json!({"board":f.board,"bus":{"name":"D[0..7]"},"expected_revision":revision});
    let reply = f.s.execute(RESOLVE_BUS, &params).unwrap();
    assert_eq!(f.s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &f.s.snapshot().unwrap()));
    assert_eq!(f.s.apply(RESOLVE_BUS, &params).unwrap(), revision);

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(before.clone());
    let reader_reply = reader.execute(RESOLVE_BUS, &json!({"board":f.board,"bus":{"name":"D[0..7]"}})).unwrap();
    assert_eq!(reader_reply["bus"], reply["bus"]);
    assert_eq!(reader_reply["members"], reply["members"]);
    assert_eq!(reader_reply["connection_count"], reply["connection_count"]);

    let stale = f.s.execute(RESOLVE_BUS, &json!({"board":f.board,"bus":{"name":"D[0..7]"},"expected_revision":revision + 1})).unwrap_err();
    assert_eq!(stale.code(), ErrorCode::StaleRevision);

    // Malformed `bus` shapes are rejected as `InvalidParams`.
    for bad in [
        json!({}),
        json!({"name":""}),
        json!({"label":f.bus_label_id}),
        json!({"sheet":f.sheet.id(),"name":"D[0..7]","label":f.bus_label_id}),
        json!({"sheet":"not-a-uuid","label":f.bus_label_id}),
        json!({"sheet":f.sheet.id(),"label":"wire-1"}),
        json!({"name":"D[0..7]","extra":true}),
    ] {
        let error = f.s.execute(RESOLVE_BUS, &json!({"board":f.board,"bus":bad})).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidParams, "{bad}");
    }
}

/// A member whose only contact on the bus's sheet is a sheet pin of that name resolves to the
/// pin's schematic net instead of `no_net` (#1902).
#[test]
fn a_member_named_by_a_sheet_pin_has_its_net() {
    let mut f = bus_fixture();
    apply(&mut f.s, crate::hierarchy::CREATE_CHILD, json!({"sheet":f.sheet.id(),"name":"Child","x_nm":60 * G,"y_nm":-60 * G}));
    let child = f.s.project().unwrap().sheets().find(|sheet| sheet.target != f.sheet).unwrap().target;
    apply(&mut f.s, crate::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"D8","direction":"input","x_nm":0,"y_nm":0}));
    apply(&mut f.s, PLACE_RESISTOR, json!({"sheet":child.id(),"x_nm":8 * G,"y_nm":0}));
    let projection = f.s.project().unwrap().for_sheet(child).unwrap();
    let label = crate::schematic::WireEndpoint::Label(projection.labels[0].id);
    let terminal = projection.symbols()[0].terminals()[0];
    let from = projection.terminal_position(terminal).unwrap();
    let to = projection.endpoint_position(label).unwrap();
    let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![json!({"x_nm":from.x_nm,"y_nm":to.y_nm})] } else { vec![] };
    apply(&mut f.s, crate::DRAW_WIRE, json!({"sheet":child.id(),"from":terminal.inspect(),"to":label.inspect(),"bends":bends,"auto_heal":false}));
    apply(&mut f.s, net_labels::SET, json!({"sheet":f.sheet.id(),"id":f.bus_label_id,"name":"D[7..8]","style":"bus","x_nm":0,"y_nm":-20 * G}));

    let reply = f.s.execute(RESOLVE_BUS, &json!({"board":f.board,"bus":{"name":"D[7..8]"}})).unwrap();
    let members = reply["members"].as_array().unwrap();
    assert_eq!((&members[0]["name"], &members[0]["status"]), (&json!("D7"), &json!("matched")));
    assert_eq!(members[1]["name"], json!("D8"));
    assert_eq!(members[1]["schematic_net"], json!("D8"), "{reply}");
    assert_ne!(members[1]["status"], json!("no_net"), "{reply}");
}
