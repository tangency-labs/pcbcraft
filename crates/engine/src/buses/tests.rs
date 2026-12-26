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
    assert_eq!(report.findings[0].message, None);
}

/// Joining a bus labeled D[0..7] to one labeled D[0..15] reports one bus_label_conflict error
/// whose message names both labels and their widths; matching D[0..7] labels on the same bus
/// report none, and non-width conflicts keep no width-mismatch message.
#[test]
fn bus_width_conflict_names_both_labels_and_widths() {
    let mut s = session();
    apply(&mut s, DRAW, json!({"points":[point(0, 0), point(20 * G, 0)]}));
    apply(&mut s, DRAW, json!({"points":[point(20 * G, 0), point(40 * G, 0)]}));
    apply(&mut s, net_labels::ADD, json!({"name":"D[0..7]","style":"bus","x_nm":0,"y_nm":0}));
    let narrow = s.project().unwrap().net_labels().last().unwrap().clone();
    apply(&mut s, net_labels::ADD, json!({"name":"D[0..15]","style":"bus","x_nm":40 * G,"y_nm":0}));
    let wide = s.project().unwrap().net_labels().last().unwrap().clone();

    let report = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(report.total_findings, 1);
    assert_eq!(report.total_errors, 1);
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.severity), ("bus_label_conflict", "error"));
    assert_eq!(finding.names, [narrow.object_id(), wide.object_id()]);
    assert_eq!(finding.message.as_deref(), Some("Bus labels D[0..7] (8 members) and D[0..15] (16 members) have different widths"));

    let erc = erc::run(s.project().unwrap(), s.revision());
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&erc).unwrap());
    let ran = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(
        ran["erc_report"]["rules"][1]["result"]["bus_check"]["findings"][0]["message"],
        "Bus labels D[0..7] (8 members) and D[0..15] (16 members) have different widths"
    );

    // Same bus name with equal width but disjoint members keeps the generic label-conflict form.
    apply(&mut s, net_labels::SET, json!({"id":wide.object_id(),"name":"D[8..15]","style":"bus","x_nm":40 * G,"y_nm":0}));
    let disjoint = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(disjoint.total_findings, 1);
    assert_eq!(disjoint.findings[0].rule, "bus_label_conflict");
    assert_eq!(disjoint.findings[0].message, None);
    let ran_disjoint = s.execute(erc::RUN, &json!({})).unwrap();
    assert!(ran_disjoint["erc_report"]["rules"][1]["result"]["bus_check"]["findings"][0].get("message").is_none());

    // A reversed duplicate of D[0..7] alongside D[0..15] still describes the 8-vs-16 width mismatch,
    // while a third distinct width falls back to the generic label-conflict finding.
    apply(&mut s, net_labels::SET, json!({"id":wide.object_id(),"name":"D[0..15]","style":"bus","x_nm":40 * G,"y_nm":0}));
    apply(&mut s, net_labels::ADD, json!({"name":"D[7..0]","style":"bus","x_nm":20 * G,"y_nm":0}));
    let third = s.project().unwrap().net_labels().last().unwrap().clone();
    assert_eq!(
        s.project().unwrap().check_buses(&mut Default::default()).findings[0].message.as_deref(),
        Some("Bus labels D[0..7] (8 members) and D[0..15] (16 members) have different widths")
    );
    apply(&mut s, net_labels::SET, json!({"id":third.object_id(),"name":"D[0..3]","style":"bus","x_nm":20 * G,"y_nm":0}));
    assert_eq!(s.project().unwrap().check_buses(&mut Default::default()).findings[0].message, None);
    apply(&mut s, net_labels::DELETE, json!({"id":third.object_id()}));

    // Two D[0..7] labels on the same joined bus agree and produce no finding.
    apply(&mut s, net_labels::SET, json!({"id":wide.object_id(),"name":"D[0..7]","style":"bus","x_nm":40 * G,"y_nm":0}));
    assert_eq!(inspect(&mut s)["groups"][0]["status"], "named");
    let matching = s.project().unwrap().check_buses(&mut Default::default());
    assert_eq!(matching.total_findings, 0);
    assert!(matching.findings.is_empty());
    let ran_matching = s.execute(erc::RUN, &json!({})).unwrap();
    assert_eq!(ran_matching["erc_report"]["rules"][1]["total_findings"], 0);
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
            "no_connect_pin_connected",
            "net_names",
            "label_names"
        ]
    );
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&erc).unwrap());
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

/// Cooperative `ErcJob` evaluates buses and bus entries without triggering a synchronous
/// `borrowed_electrical_connectivity()` build on a cold snapshot, matches `erc::run`
/// byte-for-byte across all bus and entry finding kinds, and retires incrementally on `discard`.
#[test]
fn cooperative_erc_job_checks_buses_without_warming_named_graph_and_matches_sync() {
    let (mut s, _, _) = fixture();
    let sheet = s.project().unwrap().sheet_target().id();
    // Add an unnamed bus, a conflicting-label bus, and entries covering off_bus, several_buses,
    // unconnected, unlabeled, not_member, ambiguous, and several_nets.
    apply(&mut s, DRAW, json!({"points":[point(0, 30 * G), point(20 * G, 30 * G)]}));
    apply(&mut s, net_labels::ADD, json!({"sheet":sheet,"name":"A[0..1]","style":"bus","x_nm":0,"y_nm":30 * G}));
    apply(&mut s, net_labels::ADD, json!({"sheet":sheet,"name":"B[0..1]","style":"bus","x_nm":20 * G,"y_nm":30 * G}));
    // Off bus.
    apply(&mut s, PLACE_ENTRY, json!({"x_nm":0,"y_nm":-40 * G,"direction":"up_right"}));
    // Up-right entries on the main rail end two grid units above it.
    let entry = |s: &mut Session, x: i64| {
        apply(s, PLACE_ENTRY, json!({"x_nm":x * G,"y_nm":-20 * G,"direction":"up_right"}));
        s.project().unwrap().bus_entries().last().unwrap().wire_end()
    };
    entry(&mut s, 10);
    let end = entry(&mut s, 16);
    apply(&mut s, DRAW_WIRE, json!({"from":point(end.x_nm,end.y_nm),"to":point(end.x_nm,end.y_nm-6*G),"bends":[]}));
    let end = entry(&mut s, 24);
    let aliases: Vec<_> = (0..96).map(|i| format!("OTHER{i:02}")).collect();
    for name in &aliases {
        apply(&mut s, net_labels::ADD, json!({"name":name,"style":"local","x_nm":end.x_nm,"y_nm":end.y_nm}));
    }
    let end = entry(&mut s, 30);
    for name in ["D0", "D1"] {
        apply(&mut s, net_labels::ADD, json!({"name":name,"style":"local","x_nm":end.x_nm,"y_nm":end.y_nm}));
    }
    apply(&mut s, DRAW, json!({"points":[point(36 * G, -26 * G), point(36 * G, -14 * G)]}));
    entry(&mut s, 36);
    // Two distinct nets cross at the wire end without a junction.
    let end = entry(&mut s, 50);
    let (x, y) = (end.x_nm, end.y_nm);
    apply(&mut s, DRAW_WIRE, json!({"from":point(x-4*G,y),"to":point(x+4*G,y),"bends":[],"auto_heal":false}));
    apply(&mut s, net_labels::ADD, json!({"name":"D2","style":"local","x_nm":x-4*G,"y_nm":y}));
    apply(&mut s, DRAW_WIRE, json!({"from":point(x,y-6*G),"to":point(x,y+G),"bends":[],"auto_heal":false}));
    apply(&mut s, net_labels::ADD, json!({"name":"X","style":"local","x_nm":x,"y_nm":y-6*G}));
    let expected = s.project().unwrap().check_buses(&mut crate::erc::waivers::Screen::default());
    let names = |rule| &expected.findings.iter().find(|f| f.rule == rule).unwrap_or_else(|| panic!("missing {rule}: {expected:?}")).names;
    for rule in ["bus_unnamed", "bus_entry_off_bus", "bus_entry_several_buses", "bus_entry_unconnected", "bus_entry_unlabeled"] {
        assert!(names(rule).is_empty(), "{rule}");
    }
    assert_eq!(names("bus_label_conflict").len(), 2);
    assert_eq!(names("bus_entry_not_member"), &aliases);
    assert_eq!(names("bus_entry_ambiguous"), &["D0", "D1"]);
    assert_eq!(names("bus_entry_several_nets"), &["D2", "X"]);

    // Reopen as a cold snapshot so the named connectivity graph cache is empty.
    let encoded = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let mut cold_project = persistence::decode_documents(&encoded).unwrap();
    std::sync::Arc::make_mut(&mut cold_project).named_graph = std::sync::Arc::default();
    assert!(cold_project.named_graph.get().is_none(), "cold snapshot starts with empty named_graph");
    let mut cold = Session::default();
    cold.open_snapshot(cold_project);

    // Step cooperative ERC one unit at a time and confirm every step stays bounded to at most one
    // observed record and never warms the synchronous connectivity cache.
    let mut job = cold.prepare_erc(&json!({})).unwrap();
    let mut steps = 0usize;
    loop {
        erc::reset_observed();
        let done = job.step(1);
        assert!(erc::observed_count() <= 1, "one cooperative bus ERC step observed {} records", erc::observed_count());
        assert!(
            cold.project().unwrap().named_graph.get().is_none(),
            "cooperative ErcJob must not trigger synchronous borrowed_electrical_connectivity()"
        );
        if done {
            break;
        }
        steps += 1;
    }
    assert!(steps > 1, "cooperative bus ERC must yield across bounded slices");
    assert!(cold.project().unwrap().named_graph.get().is_none(), "cooperative ErcJob must leave snapshot.named_graph untouched");
    let cooperative = job.take_report().unwrap();

    // Mid-run discard on a fresh cold snapshot retires incrementally and never warms the cache.
    let mut cold_discard_project = persistence::decode_documents(&encoded).unwrap();
    std::sync::Arc::make_mut(&mut cold_discard_project).named_graph = std::sync::Arc::default();
    let mut cold_discard = Session::default();
    cold_discard.open_snapshot(cold_discard_project);
    let mut discarded = cold_discard.prepare_erc(&json!({})).unwrap();
    while discarded.progress().stage != erc::BUS.title {
        erc::reset_observed();
        assert!(!discarded.step(1));
        assert!(erc::observed_count() <= 1);
    }
    assert!(!discarded.step(16));
    assert_eq!(discarded.progress().stage, erc::BUS.title);
    discarded.discard();
    let mut retire_steps = 0usize;
    loop {
        erc::reset_observed();
        let done = discarded.step(1);
        assert!(erc::observed_count() <= 1, "one bus retirement step observed {} records", erc::observed_count());
        if done {
            break;
        }
        retire_steps += 1;
    }
    assert!(retire_steps > 0, "discarded job must retire its built state cooperatively");
    assert!(discarded.take_report().is_none());
    assert!(cold_discard.project().unwrap().named_graph.get().is_none());

    // Compare against synchronous `erc::run` for byte-identical parity and error-count parity.
    let sync = erc::run(cold.project().unwrap(), cold.revision());
    assert_eq!(sync.bus().unwrap().total_findings, expected.total_findings);
    let name_count = expected.findings.iter().map(|f| f.names.len()).sum::<usize>();
    for stage in [erc::HIERARCHY_PAIRING.title, "Releasing check indexes"] {
        let mut late = cold_discard.prepare_erc(&json!({})).unwrap();
        while late.progress().stage != stage {
            assert!(!late.step(1));
        }
        late.discard();
        erc::RELEASED_BUS_NAMES.set(0);
        loop {
            let before = erc::RELEASED_BUS_NAMES.get();
            let done = late.step(1);
            assert!(erc::RELEASED_BUS_NAMES.get() - before <= 1);
            if done {
                break;
            }
        }
        assert_eq!(erc::RELEASED_BUS_NAMES.get(), name_count, "discard at {stage}");
        assert!(late.take_report().is_none());
    }
    assert!(sync.bus().unwrap().total_errors > 0, "expected bus error findings to be counted");
    assert_eq!(cooperative.bus().unwrap().total_errors, sync.bus().unwrap().total_errors);
    assert_eq!(cooperative.total_errors(), sync.total_errors());
    assert_eq!(serde_json::to_vec(&cooperative).unwrap(), serde_json::to_vec(&sync).unwrap());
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
