//! Bus wires and entries: commands, undo, assignment checks, storage and output.
use super::*;
use crate::schematic::{GRID_NM as G, Terminal};

/// Exercise catalog validation and revision checks for every authored test operation.
fn apply(s: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params).unwrap()
}

/// Create an isolated in-memory project through the production command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s
}

/// A schematic point as command JSON.
fn point(x: i64, y: i64) -> Value {
    json!({"x_nm":x,"y_nm":y})
}

/// The current sheet's inspected buses and entries.
fn inspect(s: &mut Session) -> Value {
    let sheet = s.project().unwrap().sheet_target();
    s.execute(INSPECT, &json!({"sheet":sheet.id()})).unwrap()
}

/// Each entry's status, in identity order.
fn statuses(s: &mut Session) -> Vec<String> {
    inspect(s)["entries"].as_array().unwrap().iter().map(|entry| entry["status"].as_str().unwrap().to_owned()).collect()
}

/// Place a starter resistor and return its upper (or, when level, first) pin, so a vertical
/// wire from above reaches it without crossing the other pin.
fn resistor(s: &mut Session, x: i64) -> (Terminal, Point) {
    apply(s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    let project = s.project().unwrap();
    let pins = project.symbols().last().unwrap().terminals();
    pins.iter().map(|&pin| (pin, project.terminal_position(pin).unwrap())).min_by_key(|(_, at)| at.y_nm).unwrap()
}

/// Four resistors whose upper pins carry local labels D0..D3, a bus at y = -20 grid named
/// D[0..3], and one down-right entry per pin joined to it by a vertical wire. Returns the
/// bus label's identity and the entry identities.
fn fixture() -> (Session, String, Vec<String>) {
    let mut s = session();
    let mut entries = Vec::new();
    let mut pins = Vec::new();
    for i in 0..4 {
        let (pin, at) = resistor(&mut s, i * 20 * G);
        apply(&mut s, net_labels::ADD, json!({"name":format!("D{i}"),"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
        pins.push((pin, at));
    }
    apply(&mut s, DRAW, json!({"points":[point(-10 * G, -20 * G), point(80 * G, -20 * G)]}));
    apply(&mut s, net_labels::ADD, json!({"name":"D[0..3]","style":"bus","x_nm":-10 * G,"y_nm":-20 * G}));
    let label = s.project().unwrap().net_labels().last().unwrap().object_id();
    for (pin, at) in pins {
        apply(&mut s, PLACE_ENTRY, json!({"x_nm":at.x_nm - 2 * G,"y_nm":-20 * G,"direction":"down_right"}));
        entries.push(s.project().unwrap().bus_entries().last().unwrap().object_id());
        apply(&mut s, DRAW_WIRE, json!({"from":point(at.x_nm, -18 * G),"to":pin.inspect(),"bends":[]}));
    }
    (s, label, entries)
}

/// Directions turn and mirror through all four diagonals and round-trip their spelling.
#[test]
fn directions_rotate_and_mirror() {
    let mut turned = Direction::UpRight;
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(turned);
        turned = turned.rotated();
    }
    assert_eq!(seen, [Direction::UpRight, Direction::UpLeft, Direction::DownLeft, Direction::DownRight]);
    assert_eq!(turned, Direction::UpRight);
    assert_eq!(Direction::UpRight.mirrored(MirrorAxis::Horizontal), Direction::UpLeft);
    assert_eq!(Direction::UpRight.mirrored(MirrorAxis::Vertical), Direction::DownRight);
    for direction in Direction::ALL {
        assert_eq!(Direction::parse(direction.as_str()), Some(direction));
    }
    assert_eq!(Direction::parse("up"), None);
}

/// Draw, reshape and delete a bus and place, turn and delete an entry; each edit is one undo
/// step, an unchanged edit records nothing and identities stay stable through undo and redo.
#[test]
fn edits_are_single_undo_steps() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0), point(10 * G, 10 * G)]}));
    let bus = inspect(&mut s)["buses"][0]["id"].as_str().unwrap().to_owned();
    assert!(bus.starts_with("bus-"));
    let drawn = s.revision();
    apply(&mut s, SET, json!({"id":bus,"points":[point(0, 0), point(10 * G, 0), point(10 * G, 10 * G)]}));
    assert_eq!(s.revision(), drawn, "an unchanged edit records no history");
    apply(&mut s, SET, json!({"id":bus,"points":[point(0, 0), point(20 * G, 0)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":0,"direction":"up_right"}));
    let entry = inspect(&mut s)["bus_entries"][0].clone();
    let id = entry["id"].as_str().unwrap().to_owned();
    assert_eq!(entry["wire_end"], point(6 * G, -2 * G));
    apply(&mut s, SET_ENTRY, json!({"id":id,"x_nm":4 * G,"y_nm":0,"direction":"down_left"}));
    assert_eq!(inspect(&mut s)["bus_entries"][0]["wire_end"], point(2 * G, 2 * G));
    let turned = s.revision();
    apply(&mut s, SET_ENTRY, json!({"id":id,"x_nm":4 * G,"y_nm":0}));
    assert_eq!(s.revision(), turned, "an omitted direction keeps the current one");
    let schematic = s.project().unwrap().inspect_schematic();
    assert_eq!(schematic["buses"][0]["id"], json!(bus));
    assert_eq!(schematic["bus_entries"][0]["status"], "unconnected");
    apply(&mut s, DELETE_ENTRY, json!({"id":id}));
    apply(&mut s, DELETE, json!({"id":bus}));
    assert!(s.project().unwrap().buses().is_empty() && s.project().unwrap().bus_entries().is_empty());
    for _ in 0..2 {
        s.apply("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!(s.project().unwrap().bus_entries()[0].direction, Direction::DownLeft);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().bus_entries()[0].direction, Direction::UpRight);
    s.apply("edit.undo", &Value::Null).unwrap();
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().buses()[0].points.len(), 3);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().buses()[0].object_id(), bus);
    assert_eq!(s.project().unwrap().buses()[0].points.len(), 2);
}

/// Invalid geometry, unknown identities, bad directions and stale revisions are refused, and a
/// refusal leaves the snapshot intact.
#[test]
fn invalid_edits_are_refused_atomically() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)]}));
    let before = s.snapshot().unwrap();
    let r = s.revision();
    for (command, params) in [
        (DRAW, json!({"points":[point(0, 0)]})),
        (DRAW, json!({"points":[point(0, 0), point(G, G)]})),
        (DRAW, json!({"points":[point(0, 0), point(0, 0)]})),
        (DRAW, json!({"points":[point(0, 0), point(crate::schematic::MAX_CENTER_NM + G, 0)]})),
        (SET, json!({"id":"bus-999","points":[point(0, 0), point(G, 0)]})),
        (DELETE, json!({"id":"bus-999"})),
        (PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up"})),
        (PLACE_ENTRY, json!({"x_nm":0,"y_nm":0})),
        (SET_ENTRY, json!({"id":"bus-entry-999","x_nm":0,"y_nm":0})),
        (DELETE_ENTRY, json!({"id":"bus-1"})),
    ] {
        let mut params = params;
        params["expected_revision"] = json!(r);
        assert!(s.apply(command, &params).is_err(), "{command} {params}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    let stale = json!({"points":[point(0, G), point(G, G)],"expected_revision":r + 1});
    assert!(s.apply(DRAW, &stale).is_err());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A dry run reports the sheet document it would change without changing anything.
#[test]
fn dry_run_previews_without_editing() {
    let mut s = session();
    let before = s.snapshot().unwrap();
    let preview = apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)],"dry_run":true}));
    assert_eq!(preview["provisional"], true);
    let changes = preview["changes"].as_array().unwrap();
    assert!(changes.iter().any(|change| change["after"].as_str().unwrap().contains("\"buses\": [")), "{preview}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Every entry reaches its own member, and drawing buses and entries leaves the netlist exactly
/// as the labels alone make it: a bus never merges nets.
#[test]
fn entries_reach_members_without_merging_nets() {
    let (mut s, _, entries) = fixture();
    let reply = inspect(&mut s);
    assert_eq!(reply["groups"][0]["status"], "named");
    assert_eq!(reply["groups"][0]["members"], json!(["D0", "D1", "D2", "D3"]));
    let members: Vec<_> = reply["entries"].as_array().unwrap().iter().map(|entry| entry["member"].as_str().unwrap().to_owned()).collect();
    assert_eq!(members, ["D0", "D1", "D2", "D3"]);
    assert_eq!(reply["entries"][0]["id"], json!(entries[0]));
    assert_eq!(s.project().unwrap().check_buses(&mut Default::default()).total_findings, 0);

    let with = s.project().unwrap().netlist().unwrap().netlist;
    let mut bare = (*s.snapshot().unwrap()).clone();
    let sheet = bare.sheet_mut();
    sheet.buses = Arc::new(Vec::new());
    sheet.bus_entries = Arc::new(Vec::new());
    assert_eq!(bare.netlist().unwrap().netlist, with);
    assert_eq!(with.nets.iter().filter(|net| net.name.starts_with('D')).count(), 4);
    assert_eq!(s.project().unwrap().bus_dangling_points(), [Point { x_nm: 80 * G, y_nm: -20 * G }], "only the far bus end is open");
}

/// Renaming the bus label so it no longer carries D3 leaves D3's entry on a name that is not a
/// member; the check reports it with the wire's name, and undo restores the assignment.
#[test]
fn label_rename_drops_a_member() {
    let (mut s, label, entries) = fixture();
    let at = s.project().unwrap().net_labels().iter().find(|l| l.object_id() == label).unwrap().at;
    apply(&mut s, net_labels::SET, json!({"id":label,"name":"D[0..2]","style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm}));
    assert_eq!(statuses(&mut s), ["connected", "connected", "connected", "not_member"]);
    let report = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.severity, finding.object.as_str()), ("bus_entry_not_member", "error", entries[3].as_str()));
    assert_eq!(finding.names, ["D3"]);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(statuses(&mut s).iter().all(|status| status == "connected"));
}

/// A second label naming the same members in another order agrees; one naming other members
/// conflicts, which is reported once at the bus and not again for each entry.
#[test]
fn conflicting_labels_are_reported_once() {
    let (mut s, label, _) = fixture();
    apply(&mut s, net_labels::ADD, json!({"name":"D[3..0]","style":"bus","x_nm":80 * G,"y_nm":-20 * G}));
    assert_eq!(inspect(&mut s)["groups"][0]["status"], "named");
    let other = s.project().unwrap().net_labels().last().unwrap().clone();
    apply(&mut s, net_labels::SET, json!({"id":other.object_id(),"name":"A[0..3]","style":"bus","x_nm":80 * G,"y_nm":-20 * G}));
    let reply = inspect(&mut s);
    assert_eq!(reply["groups"][0]["status"], "label_conflict");
    assert_eq!(reply["groups"][0]["members"], json!([]));
    assert!(statuses(&mut s).iter().all(|status| status == "bus_conflict"));
    let report = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.findings[0].rule, "bus_label_conflict");
    assert_eq!(report.findings[0].names, [label, other.object_id()]);
}

/// Without a label the bus carries no members: one warning at the bus, none per entry.
#[test]
fn unnamed_bus_is_one_warning() {
    let (mut s, label, _) = fixture();
    apply(&mut s, net_labels::DELETE, json!({"id":label}));
    assert_eq!(inspect(&mut s)["groups"][0]["status"], "unnamed");
    assert!(statuses(&mut s).iter().all(|status| status == "bus_unnamed"));
    let report = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(report.findings.iter().map(|f| (f.rule, f.severity)).collect::<Vec<_>>(), [("bus_unnamed", "warning")]);
    let erc = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(erc.bus().unwrap().total_findings, 1);
    assert_eq!(
        erc.rules.iter().map(|run| run.rule).collect::<Vec<_>>(),
        [
            "no_connect",
            "bus",
            "hierarchy_pairing",
            "undriven_input",
            "multiply_driven",
            "pin_conflict",
            "voltage_rating",
            "capacitor_polarity",
            "multiple_net_names",
            "missing_pull",
            "single_pin_net",
            "passive_only_net",
            "label_names",
        ]
    );
}

/// Entries off the bus, on two unjoined buses, with nothing at the wire end, on an unnamed
/// wire, and on a net that is two members at once are each reported with their own rule.
#[test]
fn entry_problems_have_their_own_rules() {
    let (mut s, _, _) = fixture();
    let base = s.project().unwrap().bus_entries().len();
    // Off the bus.
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":-40 * G,"direction":"up_right"}));
    // Where an unlabeled vertical bus crosses an extension of the main one; neither has an
    // end on the other, so they stay apart.
    apply(&mut s, DRAW, json!({"points":[point(90 * G, -30 * G), point(90 * G, -10 * G)]}));
    apply(&mut s, DRAW, json!({"points":[point(80 * G, -20 * G), point(100 * G, -20 * G)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":90 * G,"y_nm":-20 * G,"direction":"up_right"}));
    // Nothing at the wire end.
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":70 * G,"y_nm":-20 * G,"direction":"up_right"}));
    let statuses = statuses(&mut s);
    assert_eq!(&statuses[base..], ["off_bus", "several_buses", "unconnected"].map(str::to_owned).as_slice(), "{statuses:?}");
    let reply = inspect(&mut s);
    assert_eq!(reply["groups"].as_array().unwrap().len(), 2, "the extension joins the main bus, the crossing bus does not");
    let rules: Vec<_> = s.project().unwrap().check_buses(&mut Default::default()).findings.iter().map(|f| f.rule).collect();
    assert_eq!(rules, ["bus_unnamed", "bus_entry_off_bus", "bus_entry_several_buses", "bus_entry_unconnected"]);
}

/// An entry wire on an unnamed pin is unlabeled, and one on a net named by two members is
/// ambiguous.
#[test]
fn unlabeled_and_ambiguous_entries() {
    let (mut s, _, _) = fixture();
    let (pin, at) = resistor(&mut s, 100 * G);
    apply(&mut s, DRAW, json!({"points":[point(80 * G, -20 * G), point(120 * G, -20 * G)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":at.x_nm - 2 * G,"y_nm":-20 * G,"direction":"down_right"}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(at.x_nm, -18 * G),"to":pin.inspect(),"bends":[]}));
    assert_eq!(statuses(&mut s)[4], "unlabeled");
    let d0 = s.project().unwrap().net_labels()[0].at;
    apply(&mut s, net_labels::ADD, json!({"name":"D1","style":"local","x_nm":d0.x_nm,"y_nm":d0.y_nm}));
    let reply = inspect(&mut s);
    assert_eq!(reply["entries"][0]["status"], "ambiguous");
    assert_eq!(reply["entries"][0]["names"], json!(["D0", "D1"]));
    let rules: Vec<_> = s.project().unwrap().check_buses(&mut Default::default()).findings.iter().map(|f| f.rule).collect();
    assert!(rules.contains(&"bus_entry_unlabeled") && rules.contains(&"bus_entry_ambiguous"), "{rules:?}");
}

/// Free bus ends and entry ends are dangling hints; a wire ending on an entry is not a
/// dangling wire for the no-connect rule.
#[test]
fn dangling_points_and_wire_ends() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":0,"direction":"up_right"}));
    let points = s.project().unwrap().bus_dangling_points();
    assert_eq!(points, [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 10 * G, y_nm: 0 }, Point { x_nm: 6 * G, y_nm: -2 * G }]);
    apply(&mut s, DRAW_WIRE, json!({"from":point(6 * G, -2 * G),"to":point(6 * G, -8 * G),"bends":[]}));
    let points = s.project().unwrap().bus_dangling_points();
    assert!(!points.contains(&Point { x_nm: 6 * G, y_nm: -2 * G }), "{points:?}");
    let report = s.project().unwrap().check_no_connects(s.revision());
    let dangling: Vec<_> = report.wire_findings.iter().map(|f| f.appearance.at).collect();
    assert_eq!(dangling, [Point { x_nm: 6 * G, y_nm: -8 * G }], "only the far end dangles");
    // The entry connects the wire end on it, so that end cannot be marked no-connect.
    let on_entry = Point { x_nm: 6 * G, y_nm: -2 * G };
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == on_entry).unwrap().0;
    let revision = s.revision();
    assert!(s.execute(no_connect::SET, &json!({"target":target,"marked":true,"expected_revision":revision})).is_err());
    assert_eq!(s.revision(), revision, "the refused mark changes nothing");
}

/// A no-connect-marked wire end cannot be dragged onto a bus entry, which would connect it;
/// the refused move changes nothing, and the same end still moves to a free point.
#[test]
fn a_marked_wire_end_is_not_moved_onto_a_bus_entry() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":0,"direction":"up_right"}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(12 * G, -2 * G),"to":point(12 * G, -8 * G),"bends":[]}));
    let free = Point { x_nm: 12 * G, y_nm: -2 * G };
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == free).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let revision = s.revision();
    let onto_entry = json!({"junction":target.junction,"to":point(6 * G, -2 * G),"expected_revision":revision});
    let error = s.execute(crate::MOVE_JUNCTION, &onto_entry).unwrap_err().to_string();
    assert!(error.contains("no-connect"), "{error}");
    assert_eq!(s.revision(), revision, "the refused move changes nothing");
    apply(&mut s, crate::MOVE_JUNCTION, json!({"junction":target.junction,"to":point(14 * G, -2 * G)}));
    assert!(s.project().unwrap().wire_end_marks().all(|(_, _, conflict)| !conflict));
}

/// Healing and cleaning up wires leave buses and entries untouched, and never join a bus to a
/// wire. Each command succeeds and repairs a wire that needs it: a self-crossing route heals
/// and a jog straightens, so a refused or no-op command cannot pass.
#[test]
fn wire_repairs_leave_buses_alone() {
    let (mut s, _, _) = fixture();
    let buses = s.project().unwrap().buses().to_vec();
    let entries = s.project().unwrap().bus_entries().to_vec();
    let at = |x: i64, y: i64| Point { x_nm: x * G, y_nm: y * G };
    let route = |s: &Session, id: &str| {
        let project = s.project().unwrap();
        project.wire_path(project.wires().iter().find(|wire| wire.id() == id).unwrap())
    };
    let looped = [at(6, -60), at(6, -48), at(-4, -48), at(-4, -54), at(6, -54), at(6, -48)];
    apply(&mut s, DRAW_WIRE, json!({"from":at(-10, -60),"to":at(20, -48),"bends":looped,"auto_heal":false}));
    let crossing = s.project().unwrap().wires().last().unwrap().id();
    let jog = [at(4, -80), at(4, -78), at(6, -78), at(6, -80)];
    apply(&mut s, DRAW_WIRE, json!({"from":at(0, -80),"to":at(10, -80),"bends":jog,"auto_heal":false}));
    let jogged = s.project().unwrap().wires().last().unwrap().id();
    let repairs = [
        (HEAL_WIRES, crossing, vec![at(-10, -60), at(6, -60), at(6, -48), at(20, -48)]),
        (wire::cleanup::CLEAN_UP, jogged, vec![at(0, -80), at(10, -80)]),
    ];
    for (command, repaired, expected) in repairs {
        let wires: Vec<_> = s.project().unwrap().wires().iter().map(|wire| wire.id()).collect();
        let revision = s.revision();
        s.apply(command, &json!({"items":{"symbols":[],"wires":wires},"expected_revision":revision}))
            .unwrap_or_else(|error| panic!("{command}: {error}"));
        assert!(s.revision() > revision, "{command} repaired a wire");
        assert_eq!(route(&s, repaired.as_str()), expected, "{command}");
        assert_eq!(s.project().unwrap().buses(), buses.as_slice(), "{command}");
        assert_eq!(s.project().unwrap().bus_entries(), entries.as_slice(), "{command}");
        assert!(statuses(&mut s).iter().all(|status| status == "connected"), "{command}");
    }
}

/// An entry whose wire end sits where two wires of different nets cross without a junction
/// reaches no single member, even when one of the nets is a member's.
#[test]
fn an_entry_on_two_nets_is_not_connected() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)]}));
    apply(&mut s, net_labels::ADD, json!({"name":"D[0..1]","style":"bus","x_nm":0,"y_nm":0}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":0,"direction":"up_right"}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(2 * G, -2 * G),"to":point(10 * G, -2 * G),"bends":[],"auto_heal":false}));
    apply(&mut s, net_labels::ADD, json!({"name":"D0","style":"local","x_nm":2 * G,"y_nm":-2 * G}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(6 * G, -8 * G),"to":point(6 * G, -G),"bends":[],"auto_heal":false}));
    apply(&mut s, net_labels::ADD, json!({"name":"X","style":"local","x_nm":6 * G,"y_nm":-8 * G}));
    let reply = inspect(&mut s);
    assert_eq!(reply["entries"][0]["status"], "several_nets", "{reply}");
    assert_eq!(reply["entries"][0]["names"], json!(["D0", "X"]));
    assert!(reply["entries"][0].get("member").is_none(), "{reply}");
    let rules: Vec<_> = s.project().unwrap().check_buses(&mut Default::default()).findings.iter().map(|f| f.rule).collect();
    assert_eq!(rules, ["bus_entry_several_nets"]);
}

/// An entry's wire end cannot be placed or moved onto a wire end marked no-connect, and the
/// refused edit changes nothing.
#[test]
fn entries_respect_no_connect_marks() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(20 * G, 0)]}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(6 * G, -2 * G),"to":point(6 * G, -8 * G),"bends":[]}));
    let marked = Point { x_nm: 6 * G, y_nm: -2 * G };
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == marked).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":14 * G,"y_nm":0,"direction":"up_right"}));
    let id = s.project().unwrap().bus_entries()[0].object_id();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for (command, params) in [
        (PLACE_ENTRY, json!({"x_nm":4 * G,"y_nm":0,"direction":"up_right","expected_revision":revision})),
        (SET_ENTRY, json!({"id":id,"x_nm":4 * G,"y_nm":0,"expected_revision":revision})),
    ] {
        let error = s.execute(command, &params).unwrap_err();
        assert!(error.to_string().contains(no_connect::WIRE_BLOCKED), "{command}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{command}");
        assert_eq!(s.revision(), revision);
    }
}

/// Bus inspection is a read, so read-only sessions and revision-only MCP calls serve it, and
/// the legacy single-file encoder refuses buses instead of dropping them.
#[test]
fn inspection_is_a_read_and_legacy_encoding_refuses_buses() {
    assert!(crate::is_read_command(INSPECT));
    assert!(!crate::is_read_command(DRAW));
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(10 * G, 0)]}));
    let error = persistence::encode(s.snapshot().unwrap()).unwrap_err();
    assert!(error.contains("bus"), "{error}");
}

/// Buses and entries are saved in sheet format 15, written only while the sheet holds one: a
/// no-change save keeps every byte, moving one entry changes only its line, other formats refuse
/// them, a bus-only or entry-only sheet still needs format 15 and format 15 needs one of them,
/// and removing the last one restores the sheet's earlier format and bytes.
#[test]
fn storage_round_trip() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    let empty = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(20 * G, 0)]}));
    for x in [2, 4, 6] {
        apply(&mut s, PLACE_ENTRY, json!({"x_nm":x * G,"y_nm":0,"direction":"up_right"}));
    }
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(docs[&path].clone()).unwrap();
    assert!(saved.contains("\"buses\": [\n") && saved.contains("\"bus_entries\": [\n"), "{saved}");
    assert!(saved.contains("\"format\": \"pcbcraft-sheet/15\""), "{saved}");
    assert!(String::from_utf8(empty[&path].clone()).unwrap().contains(persistence::CURRENT_SHEET_FORMAT));
    let reopened = persistence::decode_documents(&docs).unwrap();
    assert_eq!(persistence::encode_documents(reopened.clone()).unwrap(), docs, "a no-op save keeps every byte");
    assert_eq!(reopened.for_sheet(sheet).unwrap().buses(), s.project().unwrap().buses());

    let id = s.project().unwrap().bus_entries()[1].object_id();
    apply(&mut s, SET_ENTRY, json!({"id":id,"x_nm":8 * G,"y_nm":0}));
    let moved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let (a, b) = (String::from_utf8(docs[&path].clone()).unwrap(), String::from_utf8(moved[&path].clone()).unwrap());
    let changed: Vec<_> = a.lines().zip(b.lines()).filter(|(x, y)| x != y).collect();
    assert_eq!(a.lines().count(), b.lines().count());
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].1.contains(&(8 * G).to_string()), "{changed:?}");

    let edit = |change: &dyn Fn(&mut Value)| {
        let mut bad = docs.clone();
        let mut value: Value = serde_json::from_slice(&bad[&path]).unwrap();
        change(&mut value);
        bad.insert(path.clone(), serde_json::to_vec(&value).unwrap());
        persistence::decode_documents(&bad)
    };
    assert!(edit(&|_| {}).is_ok());
    assert!(edit(&|v| v["format"] = json!("pcbcraft-sheet/9")).unwrap_err().contains("bus"), "older formats cannot carry buses");
    for format in ["pcbcraft-sheet/10", "pcbcraft-sheet/11"] {
        let refused = edit(&|v| v["format"] = json!(format)).unwrap_err();
        assert!(refused.contains("require sheet format 15"), "{format}: {refused}");
    }
    let only = |key: &'static str| {
        move |v: &mut Value| {
            v.as_object_mut().unwrap().remove(key);
        }
    };
    assert!(edit(&only("bus_entries")).is_ok(), "a bus-only sheet");
    assert!(edit(&only("buses")).is_ok(), "an entry-only sheet");
    let neither = edit(&|v| {
        only("buses")(v);
        only("bus_entries")(v);
    });
    assert!(neither.unwrap_err().contains("format 15 requires a bus or bus entry"));
    assert!(edit(&|v| v["buses"] = json!([])).is_err(), "an empty record is never written");
    assert!(edit(&|v| v["buses"][0]["points"][1] = point(G, G)).is_err(), "diagonal legs are refused");
    assert!(edit(&|v| v["bus_entries"][0]["direction"] = json!("up")).is_err());
    assert!(
        edit(&|v| {
            let id = v["buses"][0]["id"].clone();
            v["bus_entries"][0]["id"] = id;
        })
        .is_err(),
        "identities are unique on the sheet"
    );

    for entry in s.project().unwrap().bus_entries().iter().map(BusEntry::object_id).collect::<Vec<_>>() {
        apply(&mut s, DELETE_ENTRY, json!({"id":entry}));
    }
    let bus = s.project().unwrap().buses()[0].object_id();
    apply(&mut s, DELETE, json!({"id":bus}));
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap()[&path], empty[&path]);
}

/// Sheet/15 carries sheet/14's vocabulary: a bus beside a multi-line note saves as sheet/15 and
/// reopens to the same bytes, removing the last line break keeps sheet/15, and deleting the bus
/// writes sheet/14 again with the bytes of the sheet saved before it. Sheet/14 refuses bus records.
#[test]
fn buses_and_multi_line_notes_save_as_sheet_format_15() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let path = format!("sheets/{}.json", sheet.id());
    apply(&mut s, crate::sheet_text::ADD, json!({"sheet":sheet.id(),"text":"First\nsecond","x_nm":0,"y_nm":10 * G}));
    let note = s.project().unwrap().for_sheet(sheet).unwrap().texts()[0].object_id();
    let multi_line = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(multi_line[&path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/14\""));

    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(20 * G, 0)]}));
    let both = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let saved = String::from_utf8(both[&path].clone()).unwrap();
    assert!(saved.contains("\"format\": \"pcbcraft-sheet/15\""), "a bus selects sheet/15 beside a line break: {saved}");
    assert!(saved.contains(r#""text":"First\nsecond""#), "{saved}");
    let reopened = persistence::decode_documents(&both).unwrap();
    assert_eq!(reopened.for_sheet(sheet).unwrap().buses(), s.project().unwrap().buses());
    assert_eq!(persistence::encode_documents(reopened).unwrap(), both, "a no-op save keeps every byte");

    let mut as_14 = both.clone();
    as_14.insert(path.clone(), saved.replace("pcbcraft-sheet/15", "pcbcraft-sheet/14").into_bytes());
    assert!(persistence::decode_documents(&as_14).unwrap_err().contains("require sheet format 15"), "sheet/14 refuses a bus");

    apply(&mut s, crate::sheet_text::SET, json!({"sheet":sheet.id(),"id":note,"text":"First","x_nm":0,"y_nm":10 * G}));
    let single = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8(single[&path].clone()).unwrap().contains("\"format\": \"pcbcraft-sheet/15\""), "the bus keeps sheet/15");
    assert_eq!(persistence::encode_documents(persistence::decode_documents(&single).unwrap()).unwrap(), single);
    s.apply("edit.undo", &Value::Null).unwrap();

    let bus = s.project().unwrap().buses()[0].object_id();
    apply(&mut s, DELETE, json!({"id":bus}));
    let cleared = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(cleared[&path], multi_line[&path], "deleting the bus writes sheet/14 and its earlier bytes");
}

/// The PDF draws a bus as a heavy line and an entry as a plain stroke.
#[test]
fn pdf_draws_buses_and_entries() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    apply(&mut s, sheets::page::SET_PAGE, json!({"sheet":sheet.id(),"paper":"a4","orientation":"landscape","at":point(0, 0)}));
    let heavy = |s: &Session| {
        let bytes = schematic_pdf::export(s.project().unwrap(), sheet).unwrap();
        String::from_utf8_lossy(&bytes).matches("1.53071 w").count()
    };
    let before = heavy(&s);
    let plain = String::from_utf8_lossy(&schematic_pdf::export(s.project().unwrap(), sheet).unwrap()).matches(" w\n").count();
    apply(&mut s, DRAW, json!({"points":[point(20 * G, 20 * G), point(60 * G, 20 * G)]}));
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":30 * G,"y_nm":20 * G,"direction":"up_right"}));
    assert_eq!(heavy(&s), before + 1);
    let after = String::from_utf8_lossy(&schematic_pdf::export(s.project().unwrap(), sheet).unwrap()).matches(" w\n").count();
    assert_eq!(after, plain + 2);
}

/// A bus finding is waived with its sheet. A new label on the bus changes what the entry misses.
#[test]
fn a_waived_bus_finding_names_its_sheet() {
    let (mut s, label, entries) = fixture();
    let at = s.project().unwrap().net_labels().iter().find(|l| l.object_id() == label).unwrap().at;
    let rename = |s: &mut Session, name: &str| {
        apply(s, net_labels::SET, json!({"id":label,"name":name,"style":"bus","x_nm":at.x_nm,"y_nm":at.y_nm}));
    };
    rename(&mut s, "D[0..2]");
    let key = format!("bus_entry_not_member/{}", entries[3]);
    let waive = |s: &Session, finding: Value| json!({"finding":finding,"reason":"Spare","expected_revision":s.revision()});
    let params = waive(&s, json!({"key":key}));
    let refused = s.apply(crate::erc::waivers::WAIVE, &params).unwrap_err().to_string();
    assert!(refused.contains("needs its sheet"), "{refused}");
    let sheet = s.project().unwrap().check_buses(&mut Default::default()).findings[0].sheet.sheet;
    let params = waive(&s, json!({"key":key,"sheet":sheet}));
    s.apply(crate::erc::waivers::WAIVE, &params).unwrap();
    let totals = |s: &Session| {
        let report = crate::erc::run(s.project().unwrap(), s.revision());
        (report.bus().unwrap().total_findings, report.waived.len(), report.stale_waivers.len())
    };
    assert_eq!(totals(&s), (0, 1, 0));
    rename(&mut s, "D[0..1]");
    assert_eq!(totals(&s), (2, 0, 1));
}

/// Wire names and bus members that join to the same text still give different waiver circuits
/// when a name moves from one list to the other.
#[test]
fn a_bus_waiver_circuit_keeps_names_apart_from_members() {
    let text = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
    let before = waiver_circuit(&text(&["D0", "D1"]), text(&["D2"]));
    let after = waiver_circuit(&text(&["D0"]), text(&["D1", "D2"]));
    assert_eq!(before[1..], after[1..], "the joined lists are the same");
    let fingerprint = crate::erc::waivers::fingerprint;
    assert_ne!(fingerprint(&before), fingerprint(&after));
    assert_eq!(fingerprint(&before), fingerprint(&waiver_circuit(&text(&["D0", "D1"]), text(&["D2"]))));
}

/// A waiver of an entry off every bus depends on the names on its wire: renaming them makes the
/// waiver stale as changed, although the finding lists no names.
#[test]
fn an_off_bus_entry_waiver_follows_its_wire_names() {
    let (mut s, _, _) = fixture();
    let (pin, at) = resistor(&mut s, 200 * G);
    apply(&mut s, net_labels::ADD, json!({"name":"SPARE","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label = s.project().unwrap().net_labels().last().unwrap().object_id();
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":at.x_nm - 2 * G,"y_nm":-60 * G,"direction":"down_right"}));
    let entry = s.project().unwrap().bus_entries().last().unwrap().object_id();
    apply(&mut s, DRAW_WIRE, json!({"from":point(at.x_nm, -58 * G),"to":pin.inspect(),"bends":[]}));
    let finding = s.project().unwrap().check_buses(&mut Default::default()).findings.into_iter().find(|f| f.object == entry).unwrap();
    assert_eq!((finding.rule, finding.names.len()), ("bus_entry_off_bus", 0));
    let params = json!({"finding":{"key":finding.key,"sheet":finding.sheet.sheet},"reason":"Spare","expected_revision":s.revision()});
    s.apply(crate::erc::waivers::WAIVE, &params).unwrap();
    let stale = |s: &Session| {
        let report = crate::erc::run(s.project().unwrap(), s.revision());
        (report.waived.len(), report.stale_waivers.iter().map(|stale| stale.status).collect::<Vec<_>>())
    };
    assert_eq!(stale(&s), (1, vec![]));
    apply(&mut s, net_labels::SET, json!({"id":label,"name":"OTHER","style":"local","x_nm":at.x_nm,"y_nm":at.y_nm}));
    assert_eq!(stale(&s), (0, vec![crate::erc::waivers::Stale::Changed]));
}

/// Every object on the fixture sheet, as Select All builds the shared selection (#1901).
fn everything(s: &Session) -> crate::selection::Selection {
    let p = s.project().unwrap();
    crate::selection::Selection {
        symbols: p.symbols().iter().map(|symbol| symbol.id()).collect(),
        wires: p.wires().iter().map(|wire| wire.id()).collect(),
        net_labels: p.net_labels().iter().map(|label| label.object_id()).collect(),
        buses: p.buses().iter().map(Bus::object_id).collect(),
        bus_entries: p.bus_entries().iter().map(BusEntry::object_id).collect(),
        ..Default::default()
    }
}

/// Moving everything takes buses and entries along with the wires and labels (#1901): the bus
/// keeps its label, so its group stays named, and every entry stays on its wire. One undo step
/// restores the sheet.
#[test]
fn moving_everything_takes_buses_and_entries_along() {
    let (mut s, _, _) = fixture();
    let before = s.snapshot().unwrap();
    let (items, revision) = (everything(&s), s.revision());
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":items,"dx_nm":10 * G,"dy_nm":0}));
    assert_eq!(s.revision(), revision + 1);
    let p = s.snapshot().unwrap();
    let shifted = |at: Point| Point { x_nm: at.x_nm + 10 * G, ..at };
    for (old, new) in before.buses().iter().zip(p.buses()) {
        assert_eq!((new.id, new.points.clone()), (old.id, old.points.iter().copied().map(shifted).collect::<Vec<_>>()));
    }
    for (old, new) in before.bus_entries().iter().zip(p.bus_entries()) {
        assert_eq!((new.id, new.at, new.direction), (old.id, shifted(old.at), old.direction));
    }
    assert_eq!(inspect(&mut s)["groups"][0]["status"], "named");
    assert!(statuses(&mut s).iter().all(|status| status == "connected"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A bus moved on its own carries nothing else: its label and entries stay, and an entry moved
/// onto a no-connect mark is refused as Set Bus Entry refuses it.
#[test]
fn a_moved_bus_or_entry_moves_rigidly_and_alone() {
    let (mut s, label, entries) = fixture();
    let before = s.snapshot().unwrap();
    let bus = before.buses()[0].object_id();
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":{"buses":[bus]},"dx_nm":0,"dy_nm":-4 * G}));
    let p = s.snapshot().unwrap();
    assert_eq!(p.buses()[0].points, before.buses()[0].points.iter().map(|at| Point { y_nm: at.y_nm - 4 * G, ..*at }).collect::<Vec<_>>());
    assert_eq!((p.bus_entries(), p.net_labels()), (before.bus_entries(), before.net_labels()));
    assert!(p.net_labels().iter().any(|l| l.object_id() == label));
    s.apply("edit.undo", &Value::Null).unwrap();
    apply(&mut s, DRAW_WIRE, json!({"from":point(200 * G, -60 * G),"to":point(200 * G, -66 * G),"bends":[]}));
    let mark = Point { x_nm: 200 * G, y_nm: -60 * G };
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == mark).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let marked = s.snapshot().unwrap();
    let end = before.bus_entries()[0].wire_end();
    let params =
        json!({"items":{"bus_entries":[entries[0]]},"dx_nm":mark.x_nm - end.x_nm,"dy_nm":mark.y_nm - end.y_nm,"expected_revision":s.revision()});
    let error = s.execute(crate::MOVE_ITEMS, &params).unwrap_err();
    assert!(error.to_string().contains(no_connect::WIRE_BLOCKED), "{error}");
    assert!(Arc::ptr_eq(&marked, &s.snapshot().unwrap()));
}

/// A selected entry may move or mirror onto the place a selected marked wire end leaves: the
/// no-connect check sees the mark where the group puts it, not where it started.
#[test]
fn an_entry_may_take_the_place_of_a_mark_that_moves_with_it() {
    let mut s = session();
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = s.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    // Ten grid steps right of the entry's wire end: a Move by that much, or a horizontal Mirror
    // about the group's center, puts the entry's wire end where this mark starts.
    let mark = Point { x_nm: end.x_nm + 10 * G, y_nm: end.y_nm };
    apply(&mut s, DRAW_WIRE, json!({"from":point(mark.x_nm, mark.y_nm),"to":point(mark.x_nm, mark.y_nm - 6 * G),"bends":[]}));
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == mark).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let wire = s.project().unwrap().wires()[0].id();
    let items = json!({"wires":[wire],"bus_entries":[entry.object_id()],"no_connects":[target]});
    let marks = |s: &Session| s.project().unwrap().no_connect_appearances().map(|(_, at)| at).collect::<Vec<_>>();
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":items.clone(),"dx_nm":10 * G,"dy_nm":0}));
    assert_eq!(s.project().unwrap().bus_entries()[0].wire_end(), mark);
    assert_eq!(marks(&s), [Point { x_nm: mark.x_nm + 10 * G, ..mark }]);
    s.apply("edit.undo", &Value::Null).unwrap();
    apply(&mut s, crate::MIRROR_ITEMS, json!({"items":items,"axis":"horizontal"}));
    assert_eq!(s.project().unwrap().bus_entries()[0].wire_end(), mark);
    assert_eq!(marks(&s), [end]);
}

/// A mark that already sits on an entry's wire end, as a saved sheet may hold, does not block a
/// group edit that carries both along; only a conflict the edit introduces is refused.
#[test]
fn an_existing_entry_mark_conflict_moves_with_the_group() {
    let mut s = session();
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = s.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    let start = Point { x_nm: end.x_nm + 10 * G, y_nm: end.y_nm };
    apply(&mut s, DRAW_WIRE, json!({"from":point(start.x_nm, start.y_nm),"to":point(start.x_nm, start.y_nm - 6 * G),"bends":[]}));
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == start).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let wire = s.project().unwrap().wires()[0].id();
    // Moving the wire and its mark alone puts the marked end on the entry's wire end.
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":{"wires":[wire.clone()],"no_connects":[target.clone()]},"dx_nm":-10 * G,"dy_nm":0}));
    assert!(s.project().unwrap().no_connect_appearances().any(|(_, at)| at == end));

    let items = json!({"wires":[wire],"bus_entries":[entry.object_id()],"no_connects":[target]});
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":items.clone(),"dx_nm":0,"dy_nm":4 * G}));
    let moved = Point { x_nm: end.x_nm, y_nm: end.y_nm + 4 * G };
    assert_eq!(s.project().unwrap().bus_entries()[0].wire_end(), moved);
    assert!(s.project().unwrap().no_connect_appearances().any(|(_, at)| at == moved));
}

/// An entry cut together with a mark that overlaps its wire end pastes with that overlap kept:
/// only marks already in the destination refuse a pasted entry.
#[test]
fn an_entry_and_its_overlapping_mark_paste_together() {
    let mut s = session();
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_left"}));
    let entry = s.project().unwrap().bus_entries()[0].clone();
    let end = entry.wire_end();
    let start = Point { x_nm: end.x_nm + 10 * G, y_nm: end.y_nm };
    apply(&mut s, DRAW_WIRE, json!({"from":point(start.x_nm, start.y_nm),"to":point(start.x_nm, start.y_nm - 6 * G),"bends":[]}));
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == start).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let wire = s.project().unwrap().wires()[0].id();
    apply(&mut s, crate::MOVE_ITEMS, json!({"items":{"symbols":[],"wires":[wire.clone()],"no_connects":[target.clone()]},"dx_nm":-10 * G,"dy_nm":0}));
    let items = json!({"symbols":[],"wires":[wire],"bus_entries":[entry.object_id()],"no_connects":[target]});
    let cut = apply(&mut s, crate::clipboard::CUT, json!({"items":items}));
    let text = cut["clipboard"].as_str().unwrap().to_owned();
    assert!(s.project().unwrap().bus_entries().is_empty());
    apply(&mut s, crate::clipboard::PASTE, json!({"text":text,"x_nm":40 * G,"y_nm":40 * G}));
    let project = s.project().unwrap();
    let landed = project.bus_entries()[0].wire_end();
    assert!(project.no_connect_appearances().any(|(_, at)| at == landed), "the mark came along");
}

/// Deleting everything leaves no bus or entry behind (#1901), in one undo step.
#[test]
fn deleting_everything_removes_buses_and_entries() {
    let (mut s, _, _) = fixture();
    let before = s.snapshot().unwrap();
    let items = everything(&s);
    apply(&mut s, crate::DELETE_ITEMS, json!({"items":items}));
    let p = s.project().unwrap();
    assert!(p.buses().is_empty() && p.bus_entries().is_empty() && p.wires().is_empty() && p.net_labels().is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Mirroring a selection reflects its buses and entries with it, each entry flipping its
/// direction, so the entries stay on the bus and on their wires.
#[test]
fn mirroring_everything_reflects_buses_and_entries() {
    let (mut s, _, _) = fixture();
    let before = s.snapshot().unwrap();
    let items = everything(&s);
    apply(&mut s, crate::MIRROR_ITEMS, json!({"items":items,"axis":"horizontal"}));
    let p = s.snapshot().unwrap();
    let (old, new) = (&before.buses()[0].points, &p.buses()[0].points);
    let sum = old[0].x_nm + new[0].x_nm;
    assert!(old.iter().zip(new).all(|(a, b)| a.x_nm + b.x_nm == sum && a.y_nm == b.y_nm), "{old:?} {new:?}");
    assert!(p.bus_entries().iter().all(|entry| entry.direction == Direction::DownLeft));
    assert_eq!(inspect(&mut s)["groups"][0]["status"], "named");
    assert!(statuses(&mut s).iter().all(|status| status == "connected"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Copy and paste carry selected buses and entries, turned with the paste and selected after
/// it, and Cut removes them.
#[test]
fn copy_paste_and_cut_carry_buses_and_entries() {
    let (mut s, _, entries) = fixture();
    let bus = s.project().unwrap().buses()[0].object_id();
    let items = json!({"symbols":[],"wires":[],"buses":[bus],"bus_entries":[entries[0]]});
    let copied = apply(&mut s, crate::clipboard::COPY, json!({"items":items.clone()}));
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    apply(&mut s, crate::clipboard::PASTE, json!({"text":text,"x_nm":0,"y_nm":40 * G,"rotation":90}));
    let p = s.snapshot().unwrap();
    assert_eq!((p.buses().len(), p.bus_entries().len()), (2, 5));
    let (pasted, entry) = (&p.buses()[1], &p.bus_entries()[4]);
    assert!(pasted.points.iter().all(|at| at.x_nm == 0), "a quarter turn makes the bus vertical: {:?}", pasted.points);
    assert_eq!(pasted.points[0], Point { x_nm: 0, y_nm: 40 * G });
    assert_eq!(entry.direction, Direction::DownRight.rotated());
    assert!(pasted.contains(entry.at));
    apply(&mut s, crate::clipboard::CUT, json!({"items":items}));
    let p = s.project().unwrap();
    assert_eq!((p.buses().len(), p.bus_entries().len()), (1, 4));
    assert!(p.buses().iter().all(|b| b.object_id() != bus) && p.bus_entries().iter().all(|e| e.object_id() != entries[0]));
}

/// A pasted entry whose wire end would land on a no-connect mark is refused, as Place Bus
/// Entry refuses it: the paste command leaves the sheet unchanged and the paste preview reports
/// the refusal at that position, while other positions still paste.
#[test]
fn pasting_an_entry_onto_a_no_connect_mark_is_refused() {
    let mut s = session();
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":0,"direction":"up_right"}));
    let entry = s.project().unwrap().bus_entries()[0].clone();
    let copied = apply(&mut s, crate::clipboard::COPY, json!({"items":{"symbols":[],"wires":[],"bus_entries":[entry.object_id()]}}));
    let text = copied["clipboard"].as_str().unwrap().to_owned();
    apply(&mut s, DRAW_WIRE, json!({"from":point(6 * G, -2 * G),"to":point(6 * G, -8 * G),"bends":[]}));
    let mark = Point { x_nm: 6 * G, y_nm: -2 * G };
    let target = s.project().unwrap().wire_end_targets().find(|(_, at)| *at == mark).unwrap().0;
    apply(&mut s, no_connect::SET, json!({"target":target,"marked":true}));
    let marked = s.snapshot().unwrap();
    // The fragment anchors on the entry, so pasting here puts its wire end on the mark.
    let (dx, dy) = (entry.wire_end().x_nm - entry.at.x_nm, entry.wire_end().y_nm - entry.at.y_nm);
    let blocked = Point { x_nm: mark.x_nm - dx, y_nm: mark.y_nm - dy };
    let params = json!({"text":text,"x_nm":blocked.x_nm,"y_nm":blocked.y_nm,"expected_revision":s.revision()});
    let error = s.execute(crate::clipboard::PASTE, &params).unwrap_err();
    assert!(error.to_string().contains(no_connect::WIRE_BLOCKED), "{error}");
    assert!(Arc::ptr_eq(&marked, &s.snapshot().unwrap()));
    let fragment = crate::clipboard::Fragment::from_text(&text).unwrap();
    let project = s.project().unwrap();
    let preview = fragment.preview(project, project.allocation_high_water() + 1, &Default::default()).unwrap();
    let error = preview.at(blocked, 0).unwrap_err();
    assert!(error.to_string().contains(no_connect::WIRE_BLOCKED), "{error}");
    assert!(preview.at(Point { x_nm: blocked.x_nm, y_nm: blocked.y_nm - 10 * G }, 0).is_ok());
    apply(&mut s, crate::clipboard::PASTE, json!({"text":text,"x_nm":blocked.x_nm,"y_nm":blocked.y_nm - 10 * G}));
    assert_eq!(s.project().unwrap().bus_entries().len(), 2);
}

/// Splitting everything onto a new sheet takes the bus, its entries and its label along (#1901):
/// the preview lists them, the parent keeps none and the bus stays named on the child.
#[test]
fn split_sheet_moves_buses_and_entries_to_the_child() {
    let (mut s, _, entries) = fixture();
    let items = everything(&s);
    let preview = apply(&mut s, crate::sheet_split::PREVIEW, json!({"items":items.clone(),"name":"Data"}));
    let listed: BTreeSet<_> =
        preview["split_preview"]["bus_entries"].as_array().unwrap().iter().filter_map(Value::as_str).map(str::to_owned).collect();
    assert_eq!(listed, entries.into_iter().collect::<BTreeSet<_>>());
    assert_eq!(preview["split_preview"]["buses"].as_array().map(Vec::len), Some(1));
    apply(&mut s, crate::sheet_split::SPLIT, json!({"items":items,"name":"Data"}));
    let p = s.project().unwrap();
    assert!(p.buses().is_empty() && p.bus_entries().is_empty());
    let child = p.sheets().last().unwrap().target;
    let reply = s.execute(INSPECT, &json!({"sheet":child.id()})).unwrap();
    assert_eq!((reply["buses"].as_array().map(Vec::len), reply["bus_entries"].as_array().map(Vec::len)), (Some(1), Some(4)));
    assert_eq!(reply["groups"][0]["status"], "named");
    assert!(reply["entries"].as_array().unwrap().iter().all(|entry| entry["status"] == "connected"));
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().bus_entries().len(), 4);
}

/// A parent sheet whose sheet symbol shows pins `names[0]` and `names[1]`: each is a child
/// hierarchical label wired to a resistor pin. On the parent, a vertical bus labelled `D[0..1]`
/// runs left of the pins, with one up-right entry per pin joined to it by a horizontal wire.
/// Returns the session, the parent and child sheets, the bus label's identity and the entry
/// identities in pin-name order.
fn sheet_pin_fixture(names: [&str; 2]) -> (Session, SheetTarget, SheetTarget, String, Vec<String>) {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, crate::hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.target != parent).unwrap().target;
    for (i, name) in names.iter().enumerate() {
        let y = i as i64 * 20 * G;
        apply(&mut s, crate::hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":"input","x_nm":0,"y_nm":y}));
        apply(&mut s, PLACE_RESISTOR, json!({"sheet":child.id(),"x_nm":8 * G,"y_nm":y}));
        let projection = s.project().unwrap().for_sheet(child).unwrap();
        let label = projection.labels.iter().find(|label| label.name == *name).unwrap().id;
        let terminal = projection.symbols().last().unwrap().terminals()[0];
        let from = projection.terminal_position(terminal).unwrap();
        let to = projection.endpoint_position(WireEndpoint::Label(label)).unwrap();
        let bends = if from.x_nm != to.x_nm && from.y_nm != to.y_nm { vec![point(from.x_nm, to.y_nm)] } else { vec![] };
        let params = json!({"sheet":child.id(),"from":terminal.inspect(),"to":WireEndpoint::Label(label).inspect(),"bends":bends,"auto_heal":false});
        apply(&mut s, DRAW_WIRE, params);
    }
    let projection = s.project().unwrap().for_sheet(parent).unwrap();
    let mut pins: Vec<(String, u64, Point)> =
        projection.sheet_pins(&projection.subsheets[0]).map(|pin| (pin.label.name.clone(), pin.label.id, pin.at)).collect();
    pins.sort_by(|a, b| a.0.cmp(&b.0));
    let bus_x = pins.iter().map(|(_, _, at)| at.x_nm).min().unwrap() - 10 * G;
    let top = pins.iter().map(|(_, _, at)| at.y_nm).min().unwrap() - 4 * G;
    let bottom = pins.iter().map(|(_, _, at)| at.y_nm).max().unwrap() + 4 * G;
    apply(&mut s, DRAW, json!({"sheet":parent.id(),"points":[point(bus_x, top), point(bus_x, bottom)]}));
    apply(&mut s, net_labels::ADD, json!({"sheet":parent.id(),"name":"D[0..1]","style":"bus","x_nm":bus_x,"y_nm":top}));
    let label = s.project().unwrap().for_sheet(parent).unwrap().net_labels().last().unwrap().object_id();
    let mut entries = Vec::new();
    for (_, id, at) in pins {
        apply(&mut s, PLACE_ENTRY, json!({"sheet":parent.id(),"x_nm":bus_x,"y_nm":at.y_nm + 2 * G,"direction":"up_right"}));
        entries.push(s.project().unwrap().for_sheet(parent).unwrap().bus_entries().last().unwrap().object_id());
        let to = WireEndpoint::SheetPin(id).inspect();
        apply(&mut s, DRAW_WIRE, json!({"sheet":parent.id(),"from":point(bus_x + 2 * G, at.y_nm),"to":to,"bends":[]}));
    }
    (s, parent, child, label, entries)
}

/// The parent sheet's inspected buses and entries.
fn inspect_sheet(s: &mut Session, sheet: SheetTarget) -> Value {
    s.execute(INSPECT, &json!({"sheet":sheet.id()})).unwrap()
}

/// Entry wires that end on sheet pins named D0 and D1 reach those members of `D[0..1]`, the
/// members resolve to the pins' nets, and the check has nothing to report (#1902).
#[test]
fn entries_reach_members_through_sheet_pins() {
    let (mut s, parent, _, label, entries) = sheet_pin_fixture(["D0", "D1"]);
    let reply = inspect_sheet(&mut s, parent);
    assert_eq!(reply["groups"][0]["status"], "named", "{reply}");
    let states: Vec<_> = reply["entries"].as_array().unwrap().iter().map(|entry| (entry["status"].clone(), entry["member"].clone())).collect();
    assert_eq!(states, [(json!("connected"), json!("D0")), (json!("connected"), json!("D1"))], "{reply}");
    assert_eq!(reply["entries"][0]["id"], json!(entries[0]));
    assert_eq!(s.project().unwrap().check_buses(&mut Default::default()).total_findings, 0);

    let members = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":label})).unwrap();
    assert_eq!(members["members"], json!([{"name":"D0","net":"D0"},{"name":"D1","net":"D1"}]), "{members}");
}

/// A sheet pin whose name is outside the bus still leaves its entry on a name that is not a
/// member, and that member has no net on the parent sheet.
#[test]
fn a_sheet_pin_outside_the_bus_is_not_a_member() {
    let (mut s, parent, child, label, entries) = sheet_pin_fixture(["D0", "D1"]);
    let renamed = s.project().unwrap().for_sheet(child).unwrap().labels.iter().find(|label| label.name == "D1").unwrap().clone();
    apply(
        &mut s,
        crate::hierarchy::EDIT_LABEL,
        json!({"sheet":child.id(),"id":format!("label-{}", renamed.id),"name":"X1","direction":"input","x_nm":renamed.at.x_nm,"y_nm":renamed.at.y_nm}),
    );
    let reply = inspect_sheet(&mut s, parent);
    let statuses: Vec<_> = reply["entries"].as_array().unwrap().iter().map(|entry| entry["status"].clone()).collect();
    assert_eq!(statuses, [json!("connected"), json!("not_member")], "{reply}");
    let report = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(report.total_findings, 1);
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.object.as_str()), ("bus_entry_not_member", entries[1].as_str()));
    assert_eq!(finding.names, ["X1"]);
    let members = s.execute(bus::INSPECT, &json!({"sheet":parent.id(),"id":label})).unwrap();
    assert_eq!(members["members"], json!([{"name":"D0","net":"D0"},{"name":"D1","net":null}]), "{members}");

    let (mut s, parent, _, _, _) = sheet_pin_fixture(["X0", "X1"]);
    let reply = inspect_sheet(&mut s, parent);
    let names: Vec<_> = reply["entries"].as_array().unwrap().iter().map(|entry| (entry["status"].clone(), entry["names"].clone())).collect();
    assert_eq!(names, [(json!("not_member"), json!(["X0"])), (json!("not_member"), json!(["X1"]))], "{reply}");
}

/// Place one bus port on a new child with its pin on the left edge.
fn port_fixture(s: &mut Session, owner: SheetTarget, x: i64, title: &str, name: &str) -> (SheetTarget, Point) {
    port_fixture_at(s, owner, x, 0, title, name)
}

/// Position a child at a chosen row so independent trunks can reach its bus pin.
fn port_fixture_at(s: &mut Session, owner: SheetTarget, x: i64, y: i64, title: &str, name: &str) -> (SheetTarget, Point) {
    apply(s, hierarchy::CREATE_CHILD, json!({"sheet":owner.id(),"name":title,"x_nm":x,"y_nm":y}));
    let child = s.project().unwrap().sheets().find(|sh| sh.name == title).unwrap().target;
    apply(s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"bus":true,"direction":"input","x_nm":0,"y_nm":4*G}));
    let view = s.project().unwrap().for_sheet(owner).unwrap();
    let pin = view.sheet_pins(view.sheet_symbols().last().unwrap()).next().unwrap();
    assert!(pin.label.bus && view.is_bus_port(pin.at));
    assert!(view.endpoint_position(WireEndpoint::SheetPin(pin.label.id)).is_none());
    (child, pin.at)
}

/// Local labels provide the electrical ends. A port alone has no scalar identity.
fn local_member(s: &mut Session, sheet: SheetTarget, name: &str, y: i64) -> Terminal {
    apply(s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":-20*G,"y_nm":y}));
    let view = s.project().unwrap().for_sheet(sheet).unwrap();
    let pin = view.symbols().last().unwrap().terminals()[0];
    let at = view.terminal_position(pin).unwrap();
    apply(s, net_labels::ADD, json!({"sheet":sheet.id(),"style":"local","name":name,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    pin
}

/// The count is the number of individual signals, independent of grouping and order.
#[test]
fn width_marks_require_space_and_agreeing_ports() {
    for (distance, sink, width) in [(40, "LINK{CLK D[3..0]}", Some(5)), (4, "LINK{CLK D[3..0]}", None), (40, "LINK{CLK X[0..3]}", None)] {
        let mut s = session();
        let main = s.project().unwrap().sheet_target();
        let (_, a) = port_fixture(&mut s, main, 0, "Source", "LINK{D[0..3] CLK}");
        let (_, b) = port_fixture(&mut s, main, distance * G, "Sink", sink);
        apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[a,b]}));
        let marks = s.project().unwrap().bus_width_marks();
        assert_eq!(marks.first().map(|m| m.width), width);
        if let Some(mark) = marks.first() {
            assert!(mark.count_at.y_nm < a.y_nm);
            assert!(mark.slash[0].y_nm > a.y_nm && mark.slash[1].y_nm < a.y_nm);
            apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[point(20*G,0), point(20*G,10*G)]}));
            assert!(s.project().unwrap().bus_width_marks().is_empty());
        }
    }
}

/// A trunk can cross a sheet with no component and no breakout. Adding one
/// local member on the middle sheet must not change any other member.
#[test]
fn bus_pin_pass_through_optional_tap_undo_and_storage() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let (middle, a) = port_fixture(&mut s, main, 25 * G, "Middle", "D[0..1]");
    let (sink, b) = port_fixture(&mut s, middle, 30 * G, "Sink", "D[1..0]");
    let (source, c) = port_fixture(&mut s, main, -30 * G, "Source", "D[0..1]");
    let left = [local_member(&mut s, source, "D0", 20 * G), local_member(&mut s, source, "D1", 40 * G)];
    let right = [local_member(&mut s, sink, "D0", 20 * G), local_member(&mut s, sink, "D1", 40 * G)];
    let check = |p: &Project, n| {
        let graph = p.electrical_connectivity();
        for i in 0..2 {
            let group = graph.net_for(left[i]).unwrap();
            assert_eq!(group.contains(&right[i]), n);
            assert!(!group.contains(&right[1 - i]));
        }
    };
    check(s.project().unwrap(), false);
    apply(&mut s, DRAW, json!({"sheet":middle.id(),"points":[point(0,b.y_nm),b]}));
    check(s.project().unwrap(), false);
    apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[c,a]}));
    check(s.project().unwrap(), true);
    assert!(s.project().unwrap().bus_dangling_points().is_empty());
    s.apply("edit.undo", &Value::Null).unwrap();
    check(s.project().unwrap(), false);
    s.apply("edit.redo", &Value::Null).unwrap();
    check(s.project().unwrap(), true);
    let info = inspect_sheet(&mut s, middle);
    assert_eq!(info["groups"][0]["ports"].as_array().unwrap().len(), 2);
    assert_eq!(info["ports"][0]["members"][0]["net"], "D0");
    let tap = local_member(&mut s, middle, "D1", 40 * G);
    let graph = s.project().unwrap().electrical_connectivity();
    assert_eq!(graph.net_for(left[0]).unwrap().len(), 2);
    assert!(graph.net_for(left[1]).unwrap().contains(&tap));
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = persistence::decode_documents(&docs).unwrap();
    check(&reopened, true);
    assert_eq!(persistence::encode_documents(reopened).unwrap(), docs);
}

/// Differently sized or named groups cannot partially join. Plain bracketed
/// hierarchical labels keep the historical scalar behavior unless opted in.
#[test]
fn bus_pin_group_conflicts_and_scalar_compatibility() {
    assert_eq!(bus::members("USB{DP DM}").unwrap(), ["USB.DP", "USB.DM"]);
    assert_eq!(bus::members("SYS{D[1..0] CLK}").unwrap(), ["SYS.D1", "SYS.D0", "SYS.CLK"]);
    assert_eq!(bus::members("{VDDQ SYS1V8}").unwrap(), ["VDDQ", "SYS1V8"]);
    for bad in ["USB{}", "USB{DP DP}", "G{A[0..2] A1}", "G{A[0..63] B}", "G{A{}}"] {
        assert!(bus::members(bad).is_err(), "{bad}");
    }
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let (a, pa) = port_fixture(&mut s, main, 0, "A", "USB{DP DM}");
    let (b, pb) = port_fixture(&mut s, main, 40 * G, "B", "USB{DP}");
    let x = local_member(&mut s, a, "USB.DP", 30 * G);
    let y = local_member(&mut s, b, "USB.DP", 30 * G);
    apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[pa,pb]}));
    assert!(!s.project().unwrap().electrical_connectivity().net_for(x).unwrap().contains(&y));
    let report = s.execute("schematic.run_erc", &json!({})).unwrap();
    let rule = report["erc_report"]["rules"].as_array().unwrap().iter().find(|r| r["rule"] == "bus").unwrap();
    assert_eq!(rule["total_findings"], 1, "{rule}");
    let id = inspect_sheet(&mut s, b)["ports"][0]["id"].clone();
    for (name, connected) in [("USB{DP DN}", false), ("USB{DM DP}", true)] {
        apply(&mut s, hierarchy::EDIT_LABEL, json!({"sheet":b.id(),"id":id,"name":name,"direction":"input","x_nm":0,"y_nm":4*G}));
        assert_eq!(s.project().unwrap().electrical_connectivity().net_for(x).unwrap().contains(&y), connected);
    }
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":b.id(),"name":"D[0..3]","direction":"output","x_nm":0,"y_nm":8*G}));
    let sheet = s.project().unwrap().for_sheet(b).unwrap();
    assert!(!sheet.hierarchical_labels().last().unwrap().bus);
}

/// A subgroup can traverse a sheet boundary in either order without carrying
/// a sibling pair, even when identical full bundles exist on both sides.
#[test]
fn nested_bus_port_only_passes_the_declared_pair() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let usb = "USB{TX{P N} RX{P N}}";
    let (a, pa) = port_fixture(&mut s, main, 0, "Controller", usb);
    let (bridge, pb) = port_fixture(&mut s, main, 50 * G, "Bridge", "USB.TX{N P}");
    let (b, pc) = port_fixture(&mut s, bridge, 45 * G, "Connector", usb);
    let names = ["USB.TX.P", "USB.TX.N", "USB.RX.P", "USB.RX.N"];
    let left = names.iter().enumerate().map(|(i, n)| local_member(&mut s, a, n, (20 + i as i64 * 20) * G)).collect::<Vec<_>>();
    let right = names.iter().enumerate().map(|(i, n)| local_member(&mut s, b, n, (20 + i as i64 * 20) * G)).collect::<Vec<_>>();
    apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[pa,pb]}));
    apply(&mut s, DRAW, json!({"sheet":bridge.id(),"points":[point(0,pc.y_nm),pc]}));
    let verify = |project: &Project, connected: bool| {
        let graph = project.electrical_connectivity();
        for (i, &from) in left.iter().enumerate() {
            let net = graph.net_for(from).unwrap();
            for (j, to) in right.iter().enumerate() {
                assert_eq!(net.contains(to), connected && i == j && i < 2, "{} -> {}", names[i], names[j]);
            }
        }
    };
    verify(s.project().unwrap(), true);
    let report = inspect_sheet(&mut s, main);
    assert_eq!(report["groups"][0]["members"], json!(names));
    assert!(report["ports"][0]["subgroups"].as_array().unwrap().contains(&json!({"name":"USB.TX{P N}","members":["USB.TX.P","USB.TX.N"]})));
    let id = inspect_sheet(&mut s, bridge)["ports"][0]["id"].clone();
    let docs = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    verify(&persistence::decode_documents(&docs).unwrap(), true);
    for name in ["USB.TX{P}", "USB{TX.P RX.N}", "USB{B{P N} RX{P N}}"] {
        apply(&mut s, hierarchy::EDIT_LABEL, json!({"sheet":bridge.id(),"id":id,"name":name,"direction":"input","x_nm":0,"y_nm":4*G}));
        verify(s.project().unwrap(), false);
        assert_eq!(inspect_sheet(&mut s, main)["groups"][0]["status"], "label_conflict");
        s.apply("edit.undo", &Value::Null).unwrap();
        verify(s.project().unwrap(), true);
    }
}

/// A breakout ending on a scalar child pin must reach the sibling's bus member
/// even when the parent has no ordinary D0 label to act as a contact.
#[test]
fn projected_scalar_member_reaches_bus_port() {
    let (mut s, parent, child, _, _) = sheet_pin_fixture(["D0", "D1"]);
    let (sink, pin) = port_fixture(&mut s, parent, -40 * G, "Sink", "D[0..1]");
    let member = local_member(&mut s, sink, "D0", 20 * G);
    let view = s.project().unwrap().for_sheet(parent).unwrap();
    let end = view.buses()[0].ends().next().unwrap();
    let mut points = vec![pin];
    if pin.y_nm != end.y_nm {
        points.push(Point { x_nm: pin.x_nm, y_nm: end.y_nm });
    }
    points.push(end);
    apply(&mut s, DRAW, json!({"sheet":parent.id(),"points":points}));
    let report = inspect_sheet(&mut s, parent);
    assert_eq!(report["entries"][0]["status"], "connected", "{report}");
    let project = s.project().unwrap();
    let pins = project.for_sheet(child).unwrap();
    let graph = project.electrical_connectivity();
    let net = graph.net_for(member).unwrap();
    assert!(net.contains(&pins.symbols()[0].terminals()[0]));
    assert!(!net.contains(&pins.symbols()[1].terminals()[0]));
}

/// A scalar port at a crossing joins both wires even without an explicit endpoint.
#[test]
fn crossing_port_cannot_become_a_bus() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    for (from, to) in [(point(0, 10 * G), point(20 * G, 10 * G)), (point(10 * G, 0), point(10 * G, 20 * G))] {
        apply(&mut s, DRAW_WIRE, json!({"from":from,"to":to,"bends":[]}));
    }
    let mut params = json!({"sheet":main.id(),"name":"D[0..1]","direction":"input","x_nm":10*G,"y_nm":10*G});
    apply(&mut s, hierarchy::ADD_LABEL, params.clone());
    let before = s.snapshot().unwrap();
    let id = before.hierarchical_labels()[0].id;
    assert!(before.wires().iter().all(|wire| !wire.endpoints().contains(&WireEndpoint::Label(id))));
    params["id"] = json!(format!("label-{id}"));
    params["expected_revision"] = json!(s.revision());
    params["bus"] = json!(true);
    let err = s.execute(hierarchy::EDIT_LABEL, &params).unwrap_err();
    assert!(err.to_string().contains("disconnect scalar"), "{err}");
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Whole-sheet isolation must preserve the member name used by the copied child pin.
#[test]
fn copied_sheet_keeps_projected_bus_members_connected() {
    for labeled in [false, true] {
        let mut source = session();
        let main = source.project().unwrap().sheet_target();
        let (sink, pin) = port_fixture(&mut source, main, 20 * G, "Receiver", "D[0..1]");
        let left = local_member(&mut source, main, "D0", 20 * G);
        let right = local_member(&mut source, sink, "D0", 20 * G);
        apply(&mut source, DRAW, json!({"sheet":main.id(),"points":[pin,point(pin.x_nm-10*G,pin.y_nm)]}));
        if labeled {
            apply(&mut source, net_labels::ADD, json!({"sheet":main.id(),"name":"D[0..1]","style":"bus","x_nm":pin.x_nm-10*G,"y_nm":pin.y_nm}));
        }
        assert!(source.project().unwrap().electrical_connectivity().net_for(left).unwrap().contains(&right));
        let block = apply(&mut source, "schematic.capture_block", json!({"sheet":main.id(),"name":"Interface"}));
        let mut target = session();
        apply(&mut target, "schematic.insert_block", json!({"text":block["block"],"x_nm":0,"y_nm":0}));
        let project = target.project().unwrap();
        let pins: Vec<_> = project.all_symbols().map(|symbol| symbol.terminals()[0]).collect();
        assert_eq!(pins.len(), 2);
        assert!(project.electrical_connectivity().net_for(pins[0]).unwrap().contains(&pins[1]));
    }
}

/// A scalar label directly on the projected pin makes a parent-side contact
/// even when the child and the parent have no explicit wires.
#[test]
fn parent_label_blocks_scalar_port_conversion() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":main.id(),"name":"Input","x_nm":0,"y_nm":0}));
    let project = s.project().unwrap();
    let child = project.child_sheet(project.sheet_symbols()[0].id).unwrap();
    let mut params = json!({"sheet":child.id(),"name":"D[0..1]","direction":"input","x_nm":0,"y_nm":0});
    apply(&mut s, hierarchy::ADD_LABEL, params.clone());
    let view = s.project().unwrap().for_sheet(main).unwrap();
    let pin = view.sheet_pins(&view.sheet_symbols()[0]).next().unwrap();
    apply(&mut s, net_labels::ADD, json!({"sheet":main.id(),"name":"ENABLE","style":"local","x_nm":pin.at.x_nm,"y_nm":pin.at.y_nm}));
    params["id"] = json!(format!("label-{}", pin.label.id));
    params["bus"] = json!(true);
    params["expected_revision"] = json!(s.revision());
    let before = s.snapshot().unwrap();
    let err = s.execute(hierarchy::EDIT_LABEL, &params).unwrap_err();
    assert!(err.to_string().contains("disconnect scalar"), "{err}");
    assert!(std::sync::Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// Host geometry can bridge two copied terminals even though neither end of
/// the resulting electrical edge belongs to the host. An internal bridge is valid.
#[test]
fn host_trunk_must_not_short_copied_bus_ports() {
    for internal in [false, true] {
        let mut source = session();
        let root = source.project().unwrap().sheet_target();
        let mut anchors = Vec::new();
        for (title, name, y) in [("First", "D[0..1]", 4 * G), ("Second", "D[1..0]", 24 * G)] {
            let (child, pin) = port_fixture_at(&mut source, root, 28 * G, y - 4 * G, title, name);
            local_member(&mut source, child, "D0", 40 * G);
            let at = Point { x_nm: 0, y_nm: y };
            apply(&mut source, hierarchy::ADD_LABEL, json!({"sheet":root.id(),"name":name,"bus":true,"direction":"input","x_nm":0,"y_nm":y}));
            apply(&mut source, DRAW, json!({"sheet":root.id(),"points":[at,pin]}));
            anchors.push(at);
        }
        if internal {
            apply(&mut source, DRAW, json!({"sheet":root.id(),"points":anchors}));
        }
        let block = apply(&mut source, "schematic.capture_block", json!({"sheet":root.id(),"name":"Receiver"}));
        let mut target = session();
        let mut params = json!({"text":block["block"],"x_nm":0,"y_nm":0});
        apply(&mut target, "schematic.insert_block", params.clone());
        let project = target.project().unwrap();
        let terminals: Vec<_> = project.all_symbols().map(|s| s.terminals()[0]).collect();
        assert_eq!(terminals.len(), 2);
        assert_eq!(project.electrical_connectivity().net_for(terminals[0]).unwrap().contains(&terminals[1]), internal);
        let pins: Vec<_> = project.sheet_pins(&project.sheet_symbols()[0]).map(|p| p.at).collect();
        assert_eq!(pins.len(), 2);
        let mut host = session();
        apply(&mut host, DRAW, json!({"points":pins}));
        let before = host.snapshot().unwrap();
        params["expected_revision"] = json!(host.revision());
        for dry in [true, false] {
            params["dry_run"] = json!(dry);
            let result = host.execute("schematic.insert_block", &params);
            if internal {
                result.unwrap();
            } else {
                assert!(
                    matches!(&result, Err(CommandError::InvalidParams(message)) if message.contains("merge copied electrical groups")),
                    "expected the host short to be rejected (dry_run={dry}), got {:?}",
                    result.map(|_| ())
                );
                assert!(std::sync::Arc::ptr_eq(&before, &host.snapshot().unwrap()));
            }
        }
    }
}

/// A flat selection cannot carry its own trunk. A child symbol alone must
/// not keep a copied local name that would short to a destination label.
#[test]
fn flat_copy_isolates_a_local_named_like_a_projected_member() {
    let mut source = session();
    let root = source.project().unwrap().sheet_target();
    port_fixture(&mut source, root, 40 * G, "Receiver", "D[0..1]");
    local_member(&mut source, root, "D0", 20 * G);
    let view = source.snapshot().unwrap();
    let args = json!({"sheet":root.id(),"name":"Flat","objects":[format!("sheet-symbol-{}",view.sheet_symbols()[0].id)],
        "items":{"symbols":[view.symbols()[0].id()],"net_labels":[view.net_labels()[0].object_id()],"wires":[]}});
    let block = apply(&mut source, "schematic.capture_block", args);
    let mut dest = session();
    let sheet = dest.project().unwrap().sheet_target();
    let original = local_member(&mut dest, sheet, "D0", 0);
    apply(&mut dest, "schematic.insert_block", json!({"text":block["block"],"x_nm":100*G,"y_nm":100*G}));
    let project = dest.project().unwrap();
    assert_eq!(project.net_labels()[1].name, "D0~1");
    let copied = project.symbols()[1].terminals()[0];
    assert!(!project.electrical_connectivity().net_for(original).unwrap().contains(&copied));
}

/// Each pin resolves its declaration on the owning sheet, including when
/// inspected on the parent alongside a literal declaration of the same bus.
#[test]
fn variable_and_literal_members_share_one_electrical_path() {
    for (name, variable) in [("{${SIGNAL} CLK}", "${SIGNAL}"), ("{D0 CLK}", "${SIGNAL}"), ("{${TITLE} CLK}", "${TITLE}")] {
        let mut s = session();
        let main = s.project().unwrap().sheet_target();
        let (child, pin) = port_fixture(&mut s, main, 20 * G, "Receiver", name);
        apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"SIGNAL","value":"D0"}));
        apply(&mut s, crate::parameters::SET, json!({"scope":"sheet","sheet":child.id(),"name":"Title","value":"D0"}));
        let a = local_member(&mut s, main, "D0", 20 * G);
        let b = local_member(&mut s, child, variable, 20 * G);
        apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[pin,point(pin.x_nm-10*G,pin.y_nm)]}));
        for (sheet, bus_name, at) in [(main, "{D0 CLK}", pin), (child, name, Point { x_nm: 0, y_nm: 30 * G })] {
            apply(&mut s, net_labels::ADD, json!({"sheet":sheet.id(),"style":"bus","name":bus_name,"x_nm":at.x_nm,"y_nm":at.y_nm}));
            let id = s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id();
            let info = s.execute(bus::INSPECT, &json!({"sheet":sheet.id(),"id":id})).unwrap();
            assert_eq!(info["members"][0]["net"], "D0", "{info}");
        }
        assert_eq!(inspect_sheet(&mut s, main)["ports"][0]["members"][0]["net"], "D0");
        assert!(s.project().unwrap().electrical_connectivity().net_for(a).unwrap().contains(&b));
    }
}

/// Existing-net warnings include only bus paths with an actual scalar contact.
#[test]
fn pin_label_preview_warns_for_a_member_on_the_parent() {
    let mut s = session();
    let main = s.project().unwrap().sheet_target();
    let (child, pin) = port_fixture(&mut s, main, 20 * G, "Receiver", "D[0..1]");
    local_member(&mut s, main, "D0", 20 * G);
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":child.id(),"x_nm":20*G,"y_nm":20*G}));
    let view = s.project().unwrap().for_sheet(child).unwrap();
    let id = view.symbols()[0].id();
    let query = json!({"symbol":id,"pins":[{"pin":"1","name":"D0"},{"pin":"2","name":"D1"}],"style":"local"});
    assert!(view.preview_pin_labels(&query).unwrap().existing.is_empty());
    apply(&mut s, DRAW, json!({"sheet":main.id(),"points":[pin,point(pin.x_nm-10*G,pin.y_nm)]}));
    let view = s.project().unwrap().for_sheet(child).unwrap();
    let preview = view.preview_pin_labels(&query).unwrap();
    assert_eq!(preview.existing.into_iter().collect::<Vec<_>>(), ["D0"]);
}
