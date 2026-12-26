use super::*;
use crate::{
    DRAW_WIRE, PLACE_RESISTOR, PLACE_SYMBOL, Session,
    erc::{self, ErcJob, RUN, batch},
    hierarchy,
    net_labels::ADD,
    nets,
    schematic::{GRID_NM as G, Terminal},
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Exercise catalog validation and revision checks for every fixture edit.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A new in-memory project built through the shared command path.
fn session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s
}

/// Place a starter resistor on `sheet` and return its first terminal.
fn resistor(s: &mut Session, sheet: SheetTarget, x: i64) -> Terminal {
    apply(s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":x,"y_nm":0}));
    s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().terminals()[0]
}

/// Place a text label at `at` on `sheet` and return its endpoint and identity.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, at: Point) -> (Value, String) {
    apply(s, ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    let label = s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().clone();
    (label.inspect()["endpoint"].clone(), label.object_id())
}

/// Draw one wire between two endpoints on `sheet`.
fn wire(s: &mut Session, sheet: SheetTarget, from: &Value, to: &Value) {
    apply(s, DRAW_WIRE, json!({"sheet":sheet.id(),"from":from,"to":to,"bends":[]}));
}

fn point(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Assert that cooperative `ErcJob` produces the exact same JSON bytes as synchronous `erc::run`.
fn assert_batched_parity(s: &Session, step_size: usize) -> erc::Report {
    let expected = erc::run(s.project().unwrap(), s.revision());
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(step_size) {}
    let batched = job.take_report().unwrap();
    assert_eq!(batched.total_errors(), expected.total_errors(), "batched ErcJob total_errors must match synchronous erc::run");
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&expected).unwrap(), "batched ErcJob must match synchronous erc::run");
    batched
}

/// Late and missing designators must share a single incremental uniqueness pass, even
/// when reached through a parameter. Page references must not rebuild Browser order.
#[test]
fn cooperative_erc_indexes_nested_expressions_once() {
    use crate::parameters::{PAGE_BUILDS, REFERENCE_SCANS, SET};
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    for i in 0..32 {
        resistor(&mut s, sheet, i * 20 * G);
    }
    let p = s.project().unwrap();
    let reference = p.reference(p.symbols().last().unwrap()).to_owned();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":sheet.id(),"name":"Child","x_nm":0,"y_nm":40*G}));
    apply(&mut s, SET, json!({"scope":"project","name":"LATE","value":format!("${{{reference}:REFERENCE}}-${{#}}-${{##}}")}));
    let at = point(0, -30 * G);
    for name in ["${LATE}", "${ABSENT:VALUE}", "P${#}-${##}"] {
        label(&mut s, sheet, name, "local", at);
    }
    let expected = erc::run(s.project().unwrap(), s.revision());
    let names = &expected.net_names().unwrap().findings[0].names;
    for name in [format!("{reference}-1-2"), "${ABSENT:VALUE}".into(), "P1-2".into()] {
        assert!(names.iter().any(|n| n.name == name), "missing {name}: {names:?}");
    }
    let mut job = s.prepare_erc(&json!({})).unwrap();
    REFERENCE_SCANS.set(0);
    PAGE_BUILDS.set(0);
    loop {
        let before = REFERENCE_SCANS.get();
        erc::reset_observed();
        let done = job.step(1);
        assert!(erc::observed_count() <= 1);
        assert!(REFERENCE_SCANS.get() - before <= 1);
        assert_eq!(PAGE_BUILDS.get(), 0);
        if done {
            break;
        }
    }
    assert_eq!(REFERENCE_SCANS.get(), 32);
    assert_eq!(serde_json::to_vec(&job.take_report().unwrap()).unwrap(), serde_json::to_vec(&expected).unwrap());
}

/// Label SDA wired to label I2C_DATA: one warning that lists both names with their sheet,
/// object and position, and the name connectivity resolved for the net.
#[test]
fn two_labels_wired_together_give_one_warning_with_both_names_and_positions() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (sda_end, sda) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (i2c_end, i2c) = label(&mut s, sheet, "I2C_DATA", "local", point(10 * G, 0));
    wire(&mut s, sheet, &sda_end, &i2c_end);
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 1);
    assert!(!report.truncated);
    let finding = &report.findings[0];
    assert_eq!(finding.rule, MULTIPLE_NAMES);
    assert_eq!(finding.severity, "warning");
    assert_eq!(finding.key, "multiple_net_names/I2C_DATA");
    assert_eq!(finding.net, "I2C_DATA");
    assert_eq!(finding.resolved_name, "I2C_DATA", "bytewise smallest name, as the Net Inspector shows it");
    assert_eq!(finding.resolution, RESOLUTION);
    assert_eq!(finding.total_names, 2);
    let listed = finding
        .names
        .iter()
        .map(|name| {
            assert_eq!(name.total_placements, 1);
            let at = &name.placements[0];
            assert_eq!(at.source, Source::Local);
            assert_eq!(at.sheet, sheet);
            (name.name.as_str(), at.object.as_str(), at.at)
        })
        .collect::<Vec<_>>();
    assert_eq!(listed, [("I2C_DATA", i2c.as_str(), point(10 * G, 0)), ("SDA", sda.as_str(), point(0, 0))]);
    assert_batched_parity(&s, 8);
}

/// The ERC run carries the rule after no-connect and connected no-connect pins, with the same
/// findings as the direct check, and running it leaves the resolved net name exactly as it was.
#[test]
fn the_erc_run_reports_the_rule_and_leaves_the_resolved_name_alone() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (a, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (b, _) = label(&mut s, sheet, "I2C_DATA", "global", point(10 * G, 0));
    wire(&mut s, sheet, &a, &b);
    let names = |s: &Session| {
        let graph = s.project().unwrap().connectivity();
        (0..graph.nets.len()).map(|index| (graph.net_name(index), graph.net_names(index).to_vec())).collect::<Vec<_>>()
    };
    let before = names(&s);
    assert!(before.iter().any(|(name, all)| name == "I2C_DATA" && all.len() == 2), "{before:?}");
    let ran = s.execute(RUN, &json!({})).unwrap();
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    let rule_ids: Vec<_> = rules.iter().map(|rule| rule["rule"].as_str().unwrap()).collect();
    assert_eq!(
        rule_ids,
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
    assert_eq!(rules[9]["title"], erc::NET_NAMES.title);
    assert_eq!(rules[9]["total_findings"], 1);
    assert_eq!(rules[9]["result"]["net_names"], serde_json::to_value(s.project().unwrap().check_net_names()).unwrap());
    assert_eq!(rules[9]["result"]["net_names"]["findings"][0]["names"][1]["placements"][0]["source"], "local");
    assert_eq!(rules[9]["result"]["net_names"]["findings"][0]["names"][0]["placements"][0]["source"], "global");
    let (report, _) = s.erc_report().unwrap();
    assert_eq!(report.net_names().unwrap().total_findings, 1);
    assert_eq!(names(&s), before);
    assert_batched_parity(&s, 8);
}

/// One name, repeated names, bus labels, hierarchical ports with one authored label, and
/// unconnected labels with different names are not conflicts.
#[test]
fn hierarchical_ports_join_authored_names_without_adding_a_name() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let (a, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
    let (b, _) = label(&mut s, sheet, "SDA", "local", point(10 * G, 0));
    wire(&mut s, sheet, &a, &b);
    // A non-contact bus label placed on top of a local label does not count as a conflicting name.
    apply(&mut s, ADD, json!({"sheet":sheet.id(),"name":"D[0..7]","style":"bus","x_nm":0,"y_nm":0}));
    label(&mut s, sheet, "SCL", "local", point(0, 10 * G));
    label(&mut s, sheet, "I2C_CLOCK", "global", point(20 * G, 10 * G));
    // A hierarchical port wired to a single local label is not a conflict even when the port name differs.
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":sheet.id(),"name":"Child","x_nm":0,"y_nm":20 * G}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"PORT_A","direction":"input","x_nm":0,"y_nm":0}));
    let interface = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    let pin_at = s.project().unwrap().sheet_pins(&s.project().unwrap().subsheets[0]).next().unwrap().at;
    let (parent_local, _) = label(&mut s, sheet, "PARENT_SIG", "local", point(pin_at.x_nm - 10 * G, pin_at.y_nm));
    wire(&mut s, sheet, &json!({"sheet_pin":format!("label-{interface}")}), &parent_local);
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());
    assert!(!report.truncated);
    assert_batched_parity(&s, 4);

    // A second authored name across the sheet pin does conflict; PORT_A itself is not a name.
    let (child_local, _) = label(&mut s, child, "CHILD_SIG", "local", point(10 * G, 0));
    wire(&mut s, child, &json!({"label":format!("label-{interface}")}), &child_local);
    let report = assert_batched_parity(&s, 1);
    let names = report.net_names().unwrap();
    assert_eq!(names.total_findings, 1);
    let finding = &names.findings[0];
    assert_eq!(finding.rule, MULTIPLE_NAMES);
    let placements = finding.names.iter().map(|name| (name.name.as_str(), name.placements[0].sheet)).collect::<Vec<_>>();
    assert_eq!(placements, [("CHILD_SIG", child), ("PARENT_SIG", sheet)]);
}

/// Coincident child ports touch a through-wire or a bare pin at their anchor, but not one
/// another when placed on an empty point.
#[test]
fn child_ports_contact_the_middle_of_a_route_only_when_present() {
    let empty = coincident_ports(None);
    assert_eq!(empty.net_names().unwrap().total_findings, 0);
    assert_eq!(empty.pin_conflict().unwrap().total_findings, 0);
    let bare_pin = coincident_ports(Some(false));
    let bare_names = bare_pin.net_names().unwrap();
    assert_eq!(bare_names.total_findings, 1);
    assert_eq!(bare_names.findings[0].names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["B", "C"]);
    assert_eq!(bare_pin.pin_conflict().unwrap().total_findings, 2);
    let report = coincident_ports(Some(true));
    let names = report.net_names().unwrap();
    assert_eq!(names.total_findings, 1);
    assert_eq!(names.findings[0].names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
}

fn coincident_ports(contact: Option<bool>) -> erc::Report {
    let mut s = session();
    let parent = s.project().unwrap().sheet_target();
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":parent.id(),"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    let through_wire = contact == Some(true);
    let at = match contact {
        Some(true) => {
            // Draw first so the wire command cannot split the route at an existing pin.
            let (left, _) = label(&mut s, child, "A", "local", point(-10 * G, 0));
            let (right, _) = label(&mut s, child, "A", "local", point(10 * G, 0));
            wire(&mut s, child, &left, &right);
            point(0, 0)
        }
        Some(false) => {
            apply(&mut s, PLACE_SYMBOL, json!({"sheet":child.id(),"definition":"op-amp","x_nm":0,"y_nm":0}));
            let view = s.project().unwrap().for_sheet(child).unwrap();
            let output = view.symbols()[0].terminals().into_iter().find(|pin| pin.number() == "OUT").unwrap();
            view.terminal_position(output).unwrap()
        }
        None => point(0, 0),
    };
    for name in ["P", "Q"] {
        apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":"input","x_nm":at.x_nm,"y_nm":at.y_nm}));
    }
    for (i, name) in ["B", "C"].into_iter().enumerate() {
        let project = s.project().unwrap();
        let pin = project.sheet_pins(&project.subsheets[0]).nth(i).unwrap();
        let endpoint = json!({"sheet_pin":format!("label-{}", pin.label.id)});
        let position = point(pin.at.x_nm - 10 * G, pin.at.y_nm);
        let (local, _) = label(&mut s, parent, name, "local", position);
        wire(&mut s, parent, &endpoint, &local);
    }
    assert_eq!(s.project().unwrap().for_sheet(child).unwrap().wires().len(), usize::from(through_wire));
    assert_batched_parity(&s, 1)
}

/// A power symbol's Value is an authored name: GND joined to a label AGND is reported, and
/// the power placement names the symbol to select.
#[test]
fn a_power_symbol_and_a_different_label_on_one_net_are_reported() {
    let mut s = session();
    let sheet = s.project().unwrap().sheet_target();
    let pin = resistor(&mut s, sheet, 0);
    let at = s.project().unwrap().for_sheet(sheet).unwrap().terminal_position(pin).unwrap();
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    label(&mut s, sheet, "AGND", "local", at);
    let p = s.project().unwrap();
    let power = p.symbols().last().unwrap().id();
    let report = p.check_net_names();
    assert_eq!(report.total_findings, 1);
    let names = &report.findings[0].names;
    assert_eq!(names.iter().map(|name| name.name.as_str()).collect::<Vec<_>>(), ["AGND", "GND"]);
    assert_eq!(names[1].placements[0].source, Source::Power);
    assert_eq!(names[1].placements[0].object, power);
    assert_eq!(names[1].placements[0].at, at);
    assert_eq!(report.findings[0].resolved_name, "AGND");
    assert_batched_parity(&s, 4);
}

/// The same conflict on two sheets is two nets: each gets its own finding and its own key,
/// taken from the net's qualified display name, and each placement keeps its sheet.
#[test]
fn equal_conflicts_on_two_sheets_have_distinct_keys() {
    let mut s = session();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::RENAME_SHEET, json!({"sheet":root.id(),"name":"Root"}));
    apply(&mut s, CREATE_SHEET, json!({"name":"Second"}));
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    for sheet in &sheets {
        let (a, _) = label(&mut s, *sheet, "SDA", "local", point(0, 0));
        let (b, _) = label(&mut s, *sheet, "I2C_DATA", "local", point(10 * G, 0));
        wire(&mut s, *sheet, &a, &b);
    }
    let report = s.project().unwrap().check_net_names();
    assert_eq!(report.total_findings, 2);
    let ran = s.execute(RUN, &json!({})).unwrap();
    let wire_findings = ran["erc_report"]["rules"][9]["result"]["net_names"]["findings"].as_array().unwrap();
    let keys = wire_findings.iter().map(|finding| finding["key"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(keys, ["multiple_net_names/Root%3A%3AI2C_DATA", "multiple_net_names/Second%3A%3AI2C_DATA"], "qualified keys escape separators");
    for finding in &report.findings {
        let on = finding.names.iter().flat_map(|name| &name.placements).map(|at| at.sheet).collect::<Vec<_>>();
        assert_eq!(on.len(), 2);
        assert_eq!(on[0], on[1], "each net lives on one sheet");
        assert_eq!(finding.resolved_name, "I2C_DATA");
        assert_ne!(finding.net, "I2C_DATA", "colliding display names are qualified");
    }
    assert_batched_parity(&s, 4);
}

/// Placements are listed up to the bound and still counted exactly. Sixteen drawings of one
/// name are all listed; the seventeenth is counted but cut, and the report says so.
#[test]
fn placements_beyond_the_bound_are_counted_and_marked_truncated() {
    for (count, cut) in [(MAX_PLACEMENTS, false), (MAX_PLACEMENTS + 1, true)] {
        let mut s = session();
        let sheet = s.project().unwrap().sheet_target();
        let (first, _) = label(&mut s, sheet, "SDA", "local", point(0, 0));
        for index in 1..count {
            label(&mut s, sheet, "SDA", "local", point(0, i64::try_from(index).unwrap() * 10 * G));
        }
        let (other, _) = label(&mut s, sheet, "I2C_DATA", "local", point(-10 * G, 0));
        wire(&mut s, sheet, &first, &other);
        let report = s.project().unwrap().check_net_names();
        assert_eq!(report.total_findings, 1);
        let sda = &report.findings[0].names[1];
        assert_eq!(sda.name, "SDA");
        assert_eq!(sda.total_placements, count);
        assert_eq!(sda.placements.len(), MAX_PLACEMENTS);
        assert_eq!(report.truncated, cut, "{count} placements");
        assert_batched_parity(&s, 16);
    }
}

/// Distinct names on one net are listed up to `MAX_NAMES` (64) in byte order, counted exactly,
/// and marked truncated when a 65th distinct name is joined.
#[test]
fn distinct_names_beyond_the_bound_are_counted_and_marked_truncated() {
    for (count, cut) in [(MAX_NAMES, false), (MAX_NAMES + 1, true)] {
        let mut s = session();
        let sheet = s.project().unwrap().sheet_target();
        let mut prev: Option<Value> = None;
        for index in 0..count {
            let x = i64::try_from(index).unwrap() * 2 * G;
            let (end, _) = label(&mut s, sheet, &format!("N{index:03}"), "local", point(x, 0));
            if let Some(last) = prev.as_ref() {
                wire(&mut s, sheet, last, &end);
            }
            prev = Some(end);
        }
        let report = s.project().unwrap().check_net_names();
        assert_eq!(report.total_findings, 1);
        let finding = &report.findings[0];
        assert_eq!(finding.total_names, count);
        assert_eq!(finding.names.len(), MAX_NAMES);
        assert_eq!(finding.resolved_name, "N000");
        assert_eq!(finding.names.first().unwrap().name, "N000");
        assert_eq!(finding.names.last().unwrap().name, format!("N{:03}", MAX_NAMES - 1));
        assert_eq!(report.truncated, cut, "{count} distinct names");
        assert_batched_parity(&s, 32);
    }
}

/// Findings cap at `MAX_FINDINGS` (256) in key order while keeping exact totals and bounding
/// detail construction in `ErcJob` to the retained findings.
#[test]
fn findings_cap_at_bound_and_batched_erc_bounds_detail_work() {
    let build = |total_pairs: usize| {
        let mut s = session();
        for sheet in 1..4 {
            apply(&mut s, CREATE_SHEET, json!({"name": format!("Sheet {sheet}")}));
        }
        let sheets: Vec<_> = s.project().unwrap().sheets().map(|info| info.target).collect();
        let per_sheet = total_pairs.div_ceil(sheets.len());
        for pair in 0..total_pairs {
            let sheet = sheets[pair / per_sheet];
            let local_index = pair % per_sheet;
            // Reverse key order so retained findings sit at the end of the project.
            let address = total_pairs - 1 - pair;
            let (x, y) = ((local_index % 16) as i64 * 5 * G, (local_index / 16) as i64 * 3 * G);
            let (a, _) = label(&mut s, sheet, &format!("A{address:03}"), "local", point(x, y));
            let (b, _) = label(&mut s, sheet, &format!("B{address:03}"), "local", point(x + G, y));
            wire(&mut s, sheet, &a, &b);
        }
        s
    };

    for (pairs, cut) in [(MAX_FINDINGS, false), (MAX_FINDINGS + 1, true)] {
        let s = build(pairs);
        let report = s.project().unwrap().check_net_names();
        assert_eq!((report.total_findings, report.findings.len(), report.truncated), (pairs, MAX_FINDINGS, cut));
        assert_eq!(report.findings.first().unwrap().key, "multiple_net_names/A000");
        assert_eq!(report.findings.last().unwrap().key, format!("multiple_net_names/A{:03}", MAX_FINDINGS - 1));
    }

    let s = build(300);
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(256) {}
    assert_eq!(job.name_details_built(), MAX_FINDINGS, "discarded conflicts must not build detail payloads");
    let batched = job.take_report().unwrap();
    let sync = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap());
}

/// Cooperative `ErcJob` evaluates net-name conflicts (including global bridges, promoted net
/// registry entries and cold snapshots) in one-record steps without populating `named_graph`,
/// and retires partial working indexes incrementally when discarded mid-run.
#[test]
fn batched_net_names_honors_one_record_steps_cold_snapshot_and_mid_run_discard() {
    let mut s = session();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, CREATE_SHEET, json!({"name": "Aux"}));
    let aux = s.project().unwrap().sheets().nth(1).unwrap().target;
    let (a, _) = label(&mut s, root, "SDA", "local", point(0, 0));
    let (b, _) = label(&mut s, root, "I2C_DATA", "global", point(10 * G, 0));
    wire(&mut s, root, &a, &b);
    let (c, _) = label(&mut s, aux, "I2C_DATA", "global", point(0, 0));
    let (d, _) = label(&mut s, aux, "AUX_DATA", "local", point(10 * G, 0));
    wire(&mut s, aux, &c, &d);
    apply(&mut s, nets::PROMOTE, json!({"sheet": root.id(), "anchor": a}));

    let mut source = s.prepare_erc(&json!({})).unwrap().source().clone();
    Arc::make_mut(&mut source.snapshot).named_graph = Arc::default();
    let mut job = ErcJob::new(source.clone());
    let mut steps = 0usize;
    loop {
        batch::OBSERVED.set(0);
        let done = job.step(1);
        let observed = batch::OBSERVED.get();
        assert!(observed <= 1, "one step consumed {observed} records during net_names evaluation");
        assert!(source.snapshot.named_graph.get().is_none(), "cooperative ErcJob must not populate snapshot.named_graph");
        steps += 1;
        if done {
            break;
        }
    }
    assert!(steps > 10);
    let batched = job.take_report().unwrap();
    let sync = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap());
    assert_eq!(batched.net_names().unwrap().total_findings, 1);
    assert_eq!(batched.net_names().unwrap().findings[0].names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["AUX_DATA", "I2C_DATA", "SDA"]);

    // Mid-run discard inside net_names retires all partial state in bounded one-record steps.
    let mut partial = ErcJob::new(source);
    while partial.progress().stage != erc::NET_NAMES.title {
        assert!(!partial.step(1));
    }
    assert_eq!(partial.progress().stage, erc::NET_NAMES.title);
    assert!(!partial.step(8));
    partial.discard();
    let mut retired = 0usize;
    loop {
        batch::OBSERVED.set(0);
        let done = partial.step(1);
        assert!(batch::OBSERVED.get() <= 1, "retirement must stay bounded per step");
        retired += batch::OBSERVED.get();
        if done {
            break;
        }
    }
    assert!(retired > 0, "discarded net_names job retired partial indexes incrementally");
    assert!(partial.take_report().is_none());
}

/// Cooperative `ErcJob` stays bounded to one observed record per step and linear on shared rails
/// and coincident markers across many named nets, a wide multi-pin rail with net-registry active
/// numbers, digest-disambiguated qualified names, and disjoint segments on the same row/column;
/// mid-phase discard during `plan_numbers`/`assign_display_names` retires wide net collections
/// one entry at a time.
#[test]
fn batched_net_names_bounds_wide_rail_active_numbers_and_mid_display_discard() {
    let mut s = session();
    let root = s.project().unwrap().sheet_target();
    apply(&mut s, crate::sheets::RENAME_SHEET, json!({"sheet": root.id(), "name": "Root"}));
    apply(&mut s, CREATE_SHEET, json!({"name": "Generated"}));
    let generated = s.project().unwrap().sheets().nth(1).unwrap().target;

    // 1) Wide horizontal rail along y = rail_y with 20 rotated resistors (pin 1 on the rail,
    // pin 2 off the rail), 5 power symbols, 5 coincident labels at first_at, a mid-wire label
    // DGND, and an active registry entry.
    let mut rail_ends = Vec::new();
    for i in 0..20i64 {
        apply(&mut s, PLACE_SYMBOL, json!({"sheet": root.id(), "definition": "resistor", "x_nm": i * 10 * G, "y_nm": 0, "rotation": 90}));
        let pin = s.project().unwrap().for_sheet(root).unwrap().symbols().last().unwrap().terminals()[0];
        let end = pin.inspect();
        if let Some(prev) = rail_ends.last() {
            wire(&mut s, root, prev, &end);
        }
        rail_ends.push(end);
    }
    let first_at = {
        let p = s.project().unwrap();
        let sheet = p.for_sheet(root).unwrap();
        let sym = &sheet.symbols()[0];
        sheet.terminal_position(sym.terminals()[0]).unwrap()
    };
    let rail_y = first_at.y_nm;
    let gnd_def = s.libraries().latest_symbol("power", "gnd").unwrap();
    let gnd_digest = crate::library::sources::symbol_digest(&gnd_def).unwrap();
    for i in 0..5i64 {
        apply(
            &mut s,
            PLACE_SYMBOL,
            json!({
                "sheet": root.id(),
                "library": "power",
                "definition": "gnd",
                "definition_revision": gnd_def.revision(),
                "definition_digest": gnd_digest,
                "x_nm": first_at.x_nm + i * 20 * G,
                "y_nm": rail_y
            }),
        );
    }
    for k in 0..5 {
        label(&mut s, root, if k == 0 { "AGND" } else { "GND" }, "local", first_at);
    }
    // Mid-wire label strictly inside the segment [100*G, 110*G] on y = rail_y.
    label(&mut s, root, "DGND", "local", point(first_at.x_nm + 105 * G, rail_y));
    // Promote the wide rail net so plan_numbers exercises active_numbers lookup over many anchors.
    apply(&mut s, nets::PROMOTE, json!({"sheet": root.id(), "anchor": rail_ends[0]}));

    // Disjoint horizontal segment on the exact same rail_y row must stay a separate net.
    let (disj_h1, _) = label(&mut s, root, "H_ISO_A", "local", point(first_at.x_nm + 240 * G, rail_y));
    let (disj_h2, _) = label(&mut s, root, "H_ISO_B", "local", point(first_at.x_nm + 260 * G, rail_y));
    wire(&mut s, root, &disj_h1, &disj_h2);

    // Vertical rail along x = -20*G with a mid-leg marker and a disjoint vertical segment on the same column.
    let vx = -20 * G;
    let (v1, _) = label(&mut s, root, "V_A", "local", point(vx, 10 * G));
    let (v2, _) = label(&mut s, root, "V_B", "local", point(vx, 30 * G));
    wire(&mut s, root, &v1, &v2);
    label(&mut s, root, "V_MID", "local", point(vx, 20 * G));
    let (v3, _) = label(&mut s, root, "V_ISO_1", "local", point(vx, 50 * G));
    let (v4, _) = label(&mut s, root, "V_ISO_2", "local", point(vx, 70 * G));
    wire(&mut s, root, &v3, &v4);

    // 2) Many separate named nets across Root and Generated, plus unnamed promoted nets colliding
    // with a local label "Net-0002" on sheet "Generated" to exercise digest disambiguation.
    for i in 0..24i64 {
        let name = format!("SIG_{i:02}");
        let y = (i + 2) * 10 * G;
        label(&mut s, root, &name, "local", point(40 * G, y));
        label(&mut s, generated, &name, "local", point(40 * G, y));
    }
    for i in 0..4i64 {
        let y = (i + 2) * 10 * G;
        apply(&mut s, PLACE_RESISTOR, json!({"sheet": generated.id(), "x_nm": 120 * G, "y_nm": y}));
        apply(&mut s, PLACE_RESISTOR, json!({"sheet": generated.id(), "x_nm": 140 * G, "y_nm": y}));
        let p = s.project().unwrap();
        let sheet = p.for_sheet(generated).unwrap();
        let syms = sheet.symbols();
        let left = syms[syms.len() - 2].terminals()[1].inspect();
        let right = syms[syms.len() - 1].terminals()[0].inspect();
        wire(&mut s, generated, &left, &right);
        apply(&mut s, nets::PROMOTE, json!({"sheet": generated.id(), "anchor": left}));
    }
    label(&mut s, generated, "Net-0002", "local", point(180 * G, 20 * G));

    let mut source = s.prepare_erc(&json!({})).unwrap().source().clone();
    Arc::make_mut(&mut source.snapshot).named_graph = Arc::default();
    let mut job = ErcJob::new(source.clone());
    let mut enter_net_names = None;
    let mut leave_net_names = None;
    let mut total_steps = 0usize;
    loop {
        if enter_net_names.is_none() && job.progress().stage == erc::NET_NAMES.title {
            enter_net_names = Some(total_steps);
        }
        batch::OBSERVED.set(0);
        let done = job.step(1);
        let observed = batch::OBSERVED.get();
        assert!(observed <= 1, "step {total_steps} consumed {observed} records (> 1)");
        assert!(source.snapshot.named_graph.get().is_none(), "cooperative ErcJob must not populate snapshot.named_graph");
        total_steps += 1;
        if enter_net_names.is_some() && leave_net_names.is_none() && job.progress().stage != erc::NET_NAMES.title {
            leave_net_names = Some(total_steps);
        }
        if done {
            break;
        }
    }
    let batched = job.take_report().unwrap();
    let sync = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap());
    let nn = batched.net_names().unwrap();
    assert_eq!(nn.total_findings, 4, "wide rail, disjoint horizontal rail, vertical rail, and disjoint vertical rail");
    assert!(nn.findings.iter().any(|f| f.resolved_name == "AGND" && f.total_names == 3), "wide rail has AGND/DGND/GND");
    assert!(nn.findings.iter().any(|f| f.resolved_name == "H_ISO_A" && f.total_names == 2), "disjoint horizontal segment stayed separate");
    assert!(nn.findings.iter().any(|f| f.resolved_name == "V_A" && f.total_names == 3), "vertical rail includes V_MID");
    assert!(nn.findings.iter().any(|f| f.resolved_name == "V_ISO_1" && f.total_names == 2), "disjoint vertical segment stayed separate");

    // Mid-run discard during assign_display_names / plan_numbers / qualify_groups retires every
    // populated entry incrementally (well above the number of nets, proving per-entry teardown).
    let net_names_steps = leave_net_names.unwrap() - enter_net_names.unwrap();
    assert!(net_names_steps > 200, "expected substantial metered work in net_names, got {net_names_steps}");
    let mut max_retired = 0usize;
    for pct in [55usize, 70, 85] {
        let mut partial = ErcJob::new(source.clone());
        while partial.progress().stage != erc::NET_NAMES.title {
            assert!(!partial.step(1));
        }
        let advance = (net_names_steps * pct) / 100;
        for _ in 0..advance {
            batch::OBSERVED.set(0);
            assert!(!partial.step(1));
            assert!(batch::OBSERVED.get() <= 1);
        }
        partial.discard();
        let mut retired = 0usize;
        loop {
            batch::OBSERVED.set(0);
            let done = partial.step(1);
            assert!(batch::OBSERVED.get() <= 1, "retirement exceeded 1 record at pct={pct}");
            retired += batch::OBSERVED.get();
            if done {
                break;
            }
        }
        max_retired = max_retired.max(retired);
        assert!(partial.take_report().is_none());
    }
    assert!(max_retired > 250, "entry-level teardown of wide rail and named nets should retire >250 entries, got {max_retired}");
}
