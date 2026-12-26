use super::*;
use crate::{
    PLACE_RESISTOR, PLACE_SYMBOL, Session, SheetTarget,
    erc::{self, ErcJob, RUN, batch},
    net_labels::ADD,
    schematic::GRID_NM as G,
    sheets::CREATE_SHEET,
};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};

/// Exercise catalog validation and revision checks for every fixture edit.
fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A new in-memory project with a second sheet, built through the shared command path.
fn session() -> (Session, SheetTarget, SheetTarget) {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    apply(&mut s, CREATE_SHEET, json!({"name":"Second"}));
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    (s, sheets[0], sheets[1])
}

/// Place a text label on `sheet` and return its identity.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, x: i64) -> String {
    label_at(s, sheet, name, style, x, 0)
}

/// Place a text label at `(x, y)` on `sheet` and return its identity.
fn label_at(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, x: i64, y: i64) -> String {
    apply(s, ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":x,"y_nm":y}));
    s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

/// The names a finding lists, in order.
fn names(finding: &Finding) -> Vec<&str> {
    finding.names.iter().map(|name| name.name.as_str()).collect()
}

/// Assert batched `ErcJob` matches synchronous `erc::run` byte-for-byte.
fn assert_batched_parity(s: &Session, budget: usize) {
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(budget) {}
    let batched = job.take_report().unwrap();
    let sync = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap());
}

/// Both runners compare resolved spellings, including parameters shared across sheets.
#[test]
fn label_conflicts_use_resolved_parameter_values() {
    let (mut s, main, second) = session();
    apply(&mut s, crate::parameters::SET, json!({"scope":"project","name":"CLOCK","value":"CLK"}));
    label(&mut s, main, "${CLOCK}", "local", 0);
    label(&mut s, second, "CLK", "global", 0);
    label(&mut s, second, "clk", "local", 10 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 2);
    assert_eq!(names(&report.findings[0]), ["CLK", "clk"]);
    assert_eq!(names(&report.findings[1]), ["CLK"]);
    assert_batched_parity(&s, 1);
}

/// The done test: labels CLK and clk give one case-only warning; a local EN and a global EN
/// on different sheets give one local/global warning. Each lists both labels and their sheets,
/// and batched `ErcJob` matches `erc::run` byte-for-byte (including single-name local/global).
#[test]
fn case_only_and_local_global_names_give_one_warning_each() {
    let (mut s, main, _) = session();
    let upper = label(&mut s, main, "CLK", "local", 0);
    let lower = label(&mut s, main, "clk", "local", 10 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let case = &report.findings[0];
    assert_eq!((case.rule, case.severity, case.key.as_str()), (CASE_ONLY, "warning", "case_only_names/clk"));
    assert_eq!(names(case), ["CLK", "clk"]);
    assert_eq!(case.names.iter().map(|name| name.placements[0].object.as_str()).collect::<Vec<_>>(), [upper.as_str(), lower.as_str()]);
    assert_batched_parity(&s, 8);

    let (mut s, main, second) = session();
    let local = label(&mut s, main, "EN", "local", 0);
    let global = label(&mut s, second, "EN", "global", 0);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let both = &report.findings[0];
    assert_eq!((both.rule, both.severity, both.key.as_str()), (LOCAL_GLOBAL, "warning", "local_global_same_name/EN"));
    assert_eq!(names(both), ["EN"]);
    let placed = both.names[0].placements.iter().map(|at| (at.source, at.sheet, at.object.as_str())).collect::<Vec<_>>();
    assert_eq!(placed, [(Source::Local, main, local.as_str()), (Source::Global, second, global.as_str())]);
    assert!(!report.truncated);
    assert_batched_parity(&s, 8);
}

/// Repeated exact names, names that differ by more than case, and bus labels are not reported.
#[test]
fn matching_different_and_bus_names_are_not_reported() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, main, "CLK", "local", 10 * G);
    label(&mut s, second, "CLK", "local", 0);
    label(&mut s, main, "RESET", "global", 20 * G);
    label(&mut s, second, "RESET", "global", 10 * G);
    label(&mut s, main, "CLK2", "local", 30 * G);
    label(&mut s, main, "DATA[0..3]", "bus", 40 * G);
    label(&mut s, second, "data[0..3]", "bus", 20 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());
    assert_batched_parity(&s, 8);
}

/// Three spellings of one name are one case-only finding listing all three, and a power
/// symbol's Value takes part: GND and a label gnd are reported, the power placement named.
/// A power symbol with the same name as a local label does not trigger local/global reuse,
/// and once a global label is also present, the local/global finding omits the power symbol.
#[test]
fn every_spelling_and_power_names_join_one_case_only_finding() {
    let (mut s, main, second) = session();
    for (index, name) in ["Clk", "clk", "CLK"].into_iter().enumerate() {
        label(&mut s, main, name, "local", i64::try_from(index).unwrap() * 10 * G);
    }
    apply(&mut s, PLACE_RESISTOR, json!({"sheet":main.id(),"x_nm":0,"y_nm":20 * G}));
    let pin = s.project().unwrap().for_sheet(main).unwrap().symbols().last().unwrap().terminals()[0];
    let at = s.project().unwrap().for_sheet(main).unwrap().terminal_position(pin).unwrap();
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":main.id(),"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":at.x_nm,"y_nm":at.y_nm}),
    );
    label(&mut s, main, "gnd", "local", 40 * G);
    label(&mut s, main, "GND", "local", 50 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.findings.iter().map(|finding| finding.key.as_str()).collect::<Vec<_>>(), ["case_only_names/clk", "case_only_names/gnd"]);
    assert_eq!(names(&report.findings[0]), ["CLK", "Clk", "clk"]);
    assert_eq!(report.findings[0].total_names, 3);
    let gnd = &report.findings[1];
    assert_eq!(names(gnd), ["GND", "gnd"]);
    let power = &gnd.names[0].placements[1];
    assert_eq!(gnd.names[0].placements[0].source, Source::Local);
    assert_eq!(power.source, Source::Power);
    assert_eq!(power.at, at);
    assert_batched_parity(&s, 8);

    label(&mut s, second, "GND", "global", 0);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(
        report.findings.iter().map(|finding| finding.key.as_str()).collect::<Vec<_>>(),
        ["case_only_names/clk", "case_only_names/gnd", "local_global_same_name/GND"]
    );
    let lg = &report.findings[2].names[0];
    assert_eq!(lg.total_placements, 2);
    assert_eq!(lg.placements.iter().map(|p| p.source).collect::<Vec<_>>(), [Source::Local, Source::Global]);
    assert_batched_parity(&s, 8);
}

/// One local/global finding per name, however many sheets use it: two local EN labels on
/// two sheets and one global EN give one finding listing all three placements.
#[test]
fn one_local_global_finding_per_name_across_sheets() {
    let (mut s, main, second) = session();
    label(&mut s, main, "EN", "local", 0);
    label(&mut s, second, "EN", "local", 0);
    label(&mut s, second, "EN", "global", 10 * G);
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 1);
    let placements = &report.findings[0].names[0];
    assert_eq!(placements.total_placements, 3);
    let sources = placements.placements.iter().map(|at| at.source).collect::<Vec<_>>();
    assert_eq!(sources, [Source::Local, Source::Local, Source::Global]);
    assert_batched_parity(&s, 8);
}

/// The report retains sixteen placements at the boundary, then reports a precise omitted count.
#[test]
fn erc_reports_the_placement_limit_and_preserves_total() {
    let (mut s, main, second) = session();
    label(&mut s, second, "EN", "global", 0);
    for x in 0..15 {
        label(&mut s, main, "EN", "local", x * 10 * G);
    }
    for total in [16, 17] {
        if total == 17 {
            label(&mut s, main, "EN", "local", 150 * G);
        }
        let ran = s.execute(RUN, &json!({})).unwrap();
        let report = &ran["erc_report"]["rules"][10]["result"]["label_names"];
        assert_eq!(report["truncated"], total > 16);
        assert_eq!(report["total_findings"], 1);
        let usage = &report["findings"][0]["names"][0];
        assert_eq!(usage["total_placements"], total);
        assert_eq!(usage["placements"].as_array().unwrap().len(), 16);
        assert_batched_parity(&s, 8);
    }
}

/// Distinct case-only spellings cap at `MAX_NAMES` (64) in byte order while keeping exact totals.
#[test]
fn erc_reports_the_spelling_limit_and_preserves_total() {
    let spelling = |mask: usize| -> String { (0..7).map(|bit| if (mask & (1 << (6 - bit))) != 0 { 'a' } else { 'A' }).collect() };
    let (mut s, main, _) = session();
    for mask in 0..MAX_NAMES {
        let idx = i64::try_from(mask).unwrap();
        label_at(&mut s, main, &spelling(mask), "local", (idx % 16) * 5 * G, (idx / 16) * 3 * G);
    }
    for (count, cut) in [(MAX_NAMES, false), (MAX_NAMES + 1, true)] {
        if count > MAX_NAMES {
            label_at(&mut s, main, &spelling(MAX_NAMES), "local", 0, 20 * G);
        }
        let report = s.project().unwrap().check_label_names();
        assert_eq!(report.total_findings, 1);
        assert_eq!(report.truncated, cut, "{count} distinct spellings");
        let finding = &report.findings[0];
        assert_eq!(finding.total_names, count);
        assert_eq!(finding.names.len(), MAX_NAMES);
        assert_eq!(finding.names.first().unwrap().name, spelling(0));
        assert_eq!(finding.names.last().unwrap().name, spelling(MAX_NAMES - 1));
        assert_batched_parity(&s, 16);
    }
}

/// The report keeps the first 256 findings in key order, marks truncation at 257, and bounds
/// detail construction in `ErcJob` to the 256 retained findings.
#[test]
fn erc_reports_the_finding_limit_and_bounds_batched_details() {
    let build = |total: usize| {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        for sheet in 1..4 {
            apply(&mut s, CREATE_SHEET, json!({"name": format!("Sheet {sheet}")}));
        }
        let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
        let per_sheet = total.div_ceil(sheets.len() / 2);
        for idx in 0..total {
            let address = total - 1 - idx;
            let name = format!("N{address:03}");
            let local_sheet = sheets[(idx / per_sheet) * 2];
            let global_sheet = sheets[(idx / per_sheet) * 2 + 1];
            let slot = i64::try_from(idx % per_sheet).unwrap();
            let (x, y) = ((slot % 16) * 5 * G, (slot / 16) * 3 * G);
            label_at(&mut s, local_sheet, &name, "local", x, y);
            label_at(&mut s, global_sheet, &name, "global", x, y);
        }
        s
    };

    for (count, cut) in [(MAX_FINDINGS, false), (MAX_FINDINGS + 1, true)] {
        let s = build(count);
        let report = s.project().unwrap().check_label_names();
        assert_eq!((report.total_findings, report.findings.len(), report.truncated), (count, MAX_FINDINGS, cut));
        assert_eq!(report.findings[0].key, "local_global_same_name/N000");
        assert_eq!(report.findings[MAX_FINDINGS - 1].key, format!("local_global_same_name/N{:03}", MAX_FINDINGS - 1));
    }

    let s = build(300);
    // All 300 lone-label errors sort after the local/global warnings, outside the retained prefix.
    let params = json!({"severities":{"lone_global_label":"error"}});
    let mut raised = s.prepare_erc(&params).unwrap();
    while !raised.step(256) {}
    assert_eq!(raised.label_details_built(), MAX_FINDINGS);
    let result = raised.take_report().unwrap();
    let labels = result.label_names().unwrap();
    assert_eq!((labels.total_findings, labels.total_errors, labels.findings.len()), (600, 300, MAX_FINDINGS));
    let expected = erc::run_with(s.project().unwrap(), s.revision(), result.severities);
    assert_eq!(serde_json::to_vec(&result).unwrap(), serde_json::to_vec(&expected).unwrap());

    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(256) {}
    assert_eq!(job.label_details_built(), MAX_FINDINGS, "discarded label conflicts must not build detail payloads");
    let batched = job.take_report().unwrap();
    let sync = erc::run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap());
}

/// Cooperative `ErcJob` evaluates `label_names` in bounded one-record steps on a cold snapshot
/// without populating `named_graph`, retires partial working indexes incrementally on mid-run
/// discard, and returns no report on cooperative cancellation.
#[test]
fn batched_label_names_honors_one_record_steps_cold_snapshot_and_mid_run_discard() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, main, "clk", "local", 10 * G);
    label(&mut s, main, "EN", "local", 20 * G);
    label(&mut s, second, "EN", "global", 0);

    let mut source = s.prepare_erc(&json!({})).unwrap().source().clone();
    Arc::make_mut(&mut source.snapshot).named_graph = Arc::default();
    let mut job = ErcJob::new(source.clone());
    let mut steps = 0usize;
    loop {
        batch::OBSERVED.set(0);
        let done = job.step(1);
        let observed = batch::OBSERVED.get();
        assert!(observed <= 1, "one step consumed {observed} records during label_names evaluation");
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
    let labels = batched.label_names().unwrap();
    assert_eq!(labels.total_findings, 2);
    assert_eq!(labels.findings.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["case_only_names/clk", "local_global_same_name/EN"]);

    // Mid-run discard inside label_names retires partial indexes incrementally in bounded steps.
    let mut partial = ErcJob::new(source);
    while partial.progress().stage != erc::LABEL_NAMES.title {
        assert!(!partial.step(1));
    }
    assert_eq!(partial.progress().stage, erc::LABEL_NAMES.title);
    assert!(!partial.step(6));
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
    assert!(retired > 0, "discarded label_names job retired partial indexes incrementally");
    assert!(partial.take_report().is_none());

    let cancelled = s.prepare_erc(&json!({})).unwrap().run_cancellable(&AtomicBool::new(true));
    assert!(cancelled.is_none());
}

/// The ERC run carries the rule fourth, with the same findings as the direct check, and a run
/// edits nothing: the revision and every net's names stay as they were.
#[test]
fn the_erc_run_reports_label_names_without_editing() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, second, "clk", "global", 0);
    let revision = s.revision();
    let before = s.snapshot().unwrap();
    let inspected = s.inspect();
    let nets = |s: &Session| {
        let graph = s.project().unwrap().connectivity();
        (0..graph.nets.len()).map(|index| graph.net_names(index).to_vec()).collect::<Vec<_>>()
    };
    let before_nets = nets(&s);
    let ran = s.execute(RUN, &json!({})).unwrap();
    let rules = ran["erc_report"]["rules"].as_array().unwrap();
    assert_eq!(rules[10]["rule"], erc::LABEL_NAMES.id);
    assert_eq!(rules[10]["title"], "Label name conflicts");
    assert_eq!(rules[10]["total_findings"], 1);
    assert_eq!(rules[10]["result"]["label_names"], serde_json::to_value(s.project().unwrap().check_label_names()).unwrap());
    assert_eq!(rules[10]["result"]["label_names"]["findings"][0]["rule"], CASE_ONLY);
    assert_eq!(s.erc_report().unwrap().0.label_names().unwrap().total_findings, 1);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect(), inspected);
    assert_eq!(nets(&s), before_nets);
}

/// The done test: a single global label gives no finding by default; with its severity set to
/// warning through `schematic.run_erc`, one finding naming the label's id, and the report says
/// which severities it used.
#[test]
fn a_single_global_label_is_ignored_by_default_and_reported_when_raised() {
    let (mut s, _, second) = session();
    let id = label(&mut s, second, "SPARE", "global", 0);
    assert_eq!(s.project().unwrap().check_label_names().total_findings, 0);
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran["erc_report"]["rules"][10]["total_findings"], 0);
    assert_eq!(ran["erc_report"]["severities"], json!({"lone_global_label":"ignore"}));

    let ran = s.execute(RUN, &json!({"severities":{"lone_global_label":"warning"}})).unwrap();
    assert_eq!(ran["erc_report"]["severities"], json!({"lone_global_label":"warning"}));
    let (report, _) = s.erc_report().unwrap();
    let labels = report.label_names().unwrap();
    assert_eq!(labels.total_findings, 1);
    let lone = &labels.findings[0];
    assert_eq!((lone.rule, lone.severity, lone.key.as_str()), (LONE_GLOBAL, "warning", "lone_global_label/SPARE"));
    assert_eq!(
        lone.names[0].placements.iter().map(|at| (at.source, at.sheet, at.object.as_str())).collect::<Vec<_>>(),
        [(Source::Global, second, id.as_str())]
    );
    assert_eq!(report.total_findings, 1);

    let params = json!({"severities":{"lone_global_label":"error"}});
    let error = s.execute(RUN, &params).unwrap();
    let mut job = s.prepare_erc(&params).unwrap();
    while !job.step(1) {}
    let batched = job.take_report().unwrap();
    assert_eq!(batched.total_errors(), 1);
    assert_eq!(batched.current_reply(), error);
    assert_eq!(error["erc_report"]["rules"][10]["result"]["label_names"]["findings"][0]["severity"], "error");
    for severities in [json!({}), json!({"lone_global_label":"ignore"})] {
        let ignored = s.execute(RUN, &json!({"severities":severities})).unwrap();
        assert_eq!(ignored["erc_report"]["severities"]["lone_global_label"], "ignore");
        assert_eq!(ignored["erc_report"]["rules"][10]["total_findings"], 0);
    }
}

/// Global uses match exact spellings across sheets, or on one sheet. A power use is a partner,
/// not a candidate; a local use or a differently cased global spelling is not a partner.
#[test]
fn only_a_global_name_used_once_is_lone() {
    let (mut s, main, second) = session();
    label(&mut s, main, "BUS_A", "global", 0);
    label(&mut s, second, "BUS_A", "global", 0);
    label(&mut s, main, "ONLY_LOCAL", "local", 10 * G);
    label(&mut s, main, "VCC", "global", 20 * G);
    let definition = s.libraries().latest_symbol("power", "vcc").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":second.id(),"library":"power","definition":"vcc","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":30 * G,"y_nm":0}),
    );
    label(&mut s, main, "SAME_SHEET", "global", 40 * G);
    label(&mut s, main, "SAME_SHEET", "global", 50 * G);
    label(&mut s, main, "Exact", "local", 60 * G);
    let mixed = label(&mut s, second, "Exact", "global", 60 * G);
    label(&mut s, second, "exact", "global", 70 * G);
    let definition = s.libraries().latest_symbol("power", "gnd").unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":second.id(),"library":"power","definition":"gnd","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":80 * G,"y_nm":0}),
    );
    let ran = s.execute(RUN, &json!({"severities":{"lone_global_label":"warning"}})).unwrap();
    let findings = ran["erc_report"]["rules"][10]["result"]["label_names"]["findings"].as_array().unwrap();
    let keys = findings.iter().map(|finding| finding["key"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(keys, ["case_only_names/exact", "local_global_same_name/Exact", "lone_global_label/Exact", "lone_global_label/exact"]);
    let at = findings[2]["names"][0]["placements"].as_array().unwrap();
    assert_eq!(at.len(), 1, "the same-name local placement is not a global use");
    assert_eq!(at[0]["object"], mixed);
}

/// Compare the entire report: shared name indexes must also agree on bus contacts and drivers.
fn check_global_uses(s: &Session) -> erc::Report {
    let mut job = s.prepare_erc(&json!({"severities":{"lone_global_label":"warning"}})).unwrap();
    loop {
        erc::reset_observed();
        let done = job.step(1);
        assert!(erc::observed_count() <= 1);
        if done {
            break;
        }
    }
    let report = job.take_report().unwrap();
    let expected = erc::run_with(s.project().unwrap(), s.revision(), report.severities);
    assert_eq!(json!(report), json!(expected));
    report
}

/// A hierarchical pin can identify a bus member without becoming another global use.
#[test]
fn global_uses_exclude_sheet_pins_even_when_they_name_bus_members() {
    use crate::{buses, hierarchy};
    let (mut s, parent, child) = session();
    apply(&mut s, hierarchy::PLACE_SHEET, json!({"sheet":parent.id(),"child":child.id(),"x_nm":0,"y_nm":0}));
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"D0","direction":"input","x_nm":0,"y_nm":0}));
    label(&mut s, child, "D0", "global", 10 * G);
    let p = s.project().unwrap().for_sheet(parent).unwrap();
    let at = p.sheet_pins(&p.subsheets[0]).next().unwrap().at;
    let x = at.x_nm - 2 * G;
    let y = at.y_nm + 2 * G;
    let points = json!([{"x_nm":x,"y_nm":y-4*G},{"x_nm":x,"y_nm":y+4*G}]);
    apply(&mut s, buses::DRAW, json!({"sheet":parent.id(),"points":points}));
    label_at(&mut s, parent, "D[0..1]", "bus", x, y - 4 * G);
    apply(&mut s, buses::PLACE_ENTRY, json!({"sheet":parent.id(),"x_nm":x,"y_nm":y,"direction":"up_right"}));
    let report = check_global_uses(&s);
    assert_eq!(report.bus().unwrap().total_findings, 0);
    assert_eq!(report.label_names().unwrap().findings[0].key, "lone_global_label/D0");
}

/// A power symbol is a global use even if its terminal type would normally compete as a driver.
#[test]
fn global_uses_include_power_names_without_counting_them_as_competing_drivers() {
    use crate::library::{bundled_documents, sources};
    let (mut s, main, second) = session();
    let (_, docs) = bundled_documents().find(|(id, _)| *id == "power").unwrap();
    let mut symbol: Value = serde_json::from_str(&docs["symbols/gnd.json"]).unwrap();
    symbol["terminals"][0]["electrical_type"] = json!("power_out");
    let mut manifest: Value = serde_json::from_str(&docs["library.json"]).unwrap();
    manifest["id"] = json!("rails");
    let documents = json!({"library.json":manifest.to_string(),"symbols/gnd.json":symbol.to_string()});
    s.execute(sources::LOAD, &json!({"source":"custom","documents":documents})).unwrap();
    let definition = s.libraries().latest_symbol("rails", "gnd").unwrap();
    let digest = sources::symbol_digest(&definition).unwrap();
    label(&mut s, main, "RETURN", "global", 0);
    for x in [0, 20 * G] {
        apply(
            &mut s,
            PLACE_SYMBOL,
            json!({"sheet":second.id(),"library":"rails","definition":"gnd","definition_revision":definition.revision(),
                "definition_digest":digest,"value":"RETURN","x_nm":x,"y_nm":0}),
        );
    }
    let report = check_global_uses(&s);
    assert_eq!(report.label_names().unwrap().total_findings, 0);
    assert_eq!(report.multiply_driven().unwrap().total_findings, 0);
}

/// The parameter is checked before the run: unknown rules and severities are refused, and a
/// refused call keeps the previous report.
#[test]
fn unknown_severities_are_refused() {
    let (mut s, main, _) = session();
    label(&mut s, main, "SPARE", "global", 0);
    s.execute(RUN, &json!({})).unwrap();
    let kept = s.erc_report().unwrap().0;
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let inspected = s.inspect();
    for bad in [
        json!({"lone_global_label":"loud"}),
        json!({"lone_global_label":{"error":null}}),
        json!({"lone_global_label":null}),
        json!({"case_only_names":"error"}),
        json!(["warning"]),
        json!(null),
    ] {
        let params = json!({"severities":bad});
        let expected = "`severities` must map lone_global_label to ignore, warning or error";
        let error = s.execute(RUN, &params).unwrap_err();
        assert!(matches!(&error, crate::CommandError::InvalidParams(message) if message == expected), "{bad}: {error}");
        let prep_error = s.prepare_erc(&params).err().expect("prepare_erc must refuse invalid severities");
        assert!(matches!(&prep_error, crate::CommandError::InvalidParams(message) if message == expected), "{bad}: {prep_error}");
        assert!(std::sync::Arc::ptr_eq(&kept, &s.erc_report().unwrap().0));
        assert!(std::sync::Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!(s.inspect(), inspected, "Undo and Redo status remain unchanged");
    }
}

/// Hierarchical interface labels do not participate in either `case_only_names` or
/// `local_global_same_name` (neither against local/global labels nor against each other).
#[test]
fn hierarchical_interface_labels_do_not_participate() {
    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, main, "RESET", "global", 10 * G);
    for (index, name) in ["clk", "CLK", "reset", "RESET", "PORT", "port"].into_iter().enumerate() {
        apply(
            &mut s,
            crate::hierarchy::ADD_LABEL,
            json!({"sheet": second.id(), "name": name, "direction": "input", "x_nm": 0, "y_nm": i64::try_from(index).unwrap() * 4 * G}),
        );
    }
    let report = s.project().unwrap().check_label_names();
    assert_eq!(report.total_findings, 0);
    assert!(report.findings.is_empty());
    assert_batched_parity(&s, 8);
}

/// `label_names` tracks edits, stale `REPORT` status, undo/redo transitions, and native document
/// save/reopen identically across synchronous and cooperative ERC runs.
#[test]
fn label_names_follow_edits_stale_status_undo_redo_and_document_reopen() {
    fn rerun(s: &mut Session, expected_keys: &[&str]) -> Vec<u8> {
        s.execute(RUN, &json!({})).unwrap();
        let (report, status) = s.erc_report().unwrap();
        assert_eq!(status, erc::Status::Current);
        assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "current");
        let labels = report.label_names().unwrap();
        let keys: Vec<&str> = labels.findings.iter().map(|finding| finding.key.as_str()).collect();
        assert_eq!(keys, expected_keys);
        assert_batched_parity(s, 8);
        serde_json::to_vec(labels).unwrap()
    }

    let (mut s, main, second) = session();
    label(&mut s, main, "CLK", "local", 0);
    label(&mut s, second, "EN", "global", 0);
    rerun(&mut s, &[]);

    let clk_lower = label(&mut s, main, "clk", "local", 10 * G);
    label(&mut s, main, "EN", "local", 20 * G);
    assert_eq!(s.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    let both = rerun(&mut s, &["case_only_names/clk", "local_global_same_name/EN"]);

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    rerun(&mut s, &["case_only_names/clk"]);

    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(s.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    assert_eq!(rerun(&mut s, &["case_only_names/clk", "local_global_same_name/EN"]), both);

    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "not_run");
    assert_eq!(rerun(&mut s, &["case_only_names/clk", "local_global_same_name/EN"]), both);

    apply(&mut s, crate::net_labels::DELETE, json!({"sheet": main.id(), "id": clk_lower}));
    assert_eq!(s.erc_report().unwrap().1, erc::Status::Stale);
    assert_eq!(s.execute(erc::REPORT, &json!({})).unwrap()["status"], "stale");
    rerun(&mut s, &["local_global_same_name/EN"]);
}
