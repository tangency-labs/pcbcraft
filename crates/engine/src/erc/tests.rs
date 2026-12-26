use super::*;
use crate::{CONNECT_PINS, DELETE_WIRE, DRAW_WIRE, PLACE_SYMBOL, no_connect::CHECK, persistence::encode_documents};

const NC_DEVICE_LIBRARY: &str = r#"{"format":"pcbcraft-library/1","id":"erc-nc","name":"ERC no-connect pin tests","license":"MIT OR Apache-2.0"}"#;
const NC_DEVICE_SYMBOL: &str = r#"{
  "format": "pcbcraft-symbol/1",
  "id": "nc-device",
  "revision": 1,
  "name": "Device with no-connect pin",
  "reference_prefix": "U",
  "default_value": "U",
  "terminals": [
    {"id": "1", "electrical_type": "passive"},
    {"id": "2", "electrical_type": "no_connect"}
  ],
  "units": [
    {
      "id": "main",
      "drawing": [
        {"type": "rect", "min_nm": [-2540000, -2540000], "max_nm": [2540000, 2540000]}
      ],
      "pins": [
        {"terminal": "1", "at_nm": [-5080000, 0]},
        {"terminal": "2", "at_nm": [5080000, 0]}
      ]
    }
  ]
}"#;

fn load_nc_device(s: &mut Session, symbol: &str) -> String {
    s.execute(
        "library.load_source",
        &json!({
            "source": "erc-nc",
            "documents": {
                "library.json": NC_DEVICE_LIBRARY,
                "symbols/nc-device.json": symbol,
            }
        }),
    )
    .unwrap();
    let definition = s.libraries().symbol("erc-nc", "nc-device", 1).unwrap();
    crate::library::sources::symbol_digest(&definition).unwrap()
}

fn place_nc_device(s: &mut Session, digest: &str, x_nm: i64, y_nm: i64) {
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "library": "erc-nc",
            "definition": "nc-device",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": x_nm,
            "y_nm": y_nm,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
}

/// Load the synthetic device (pin 1 passive, pin 2 no_connect) and place it beside a resistor.
fn nc_device_fixture() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, NC_DEVICE_SYMBOL);
    place_nc_device(&mut s, &digest, 0, 0);
    s.apply(PLACE_SYMBOL, &json!({"definition": "resistor", "x_nm": 25_400_000, "y_nm": 0, "expected_revision": s.revision()})).unwrap();
    s
}

/// A resistor with one pin wired to an open end: one unconnected pin and one dangling wire end.
fn stub() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let pin = s.project().unwrap().symbols()[0].terminals()[0];
    s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":-25_400_000,"y_nm":0},"bends":[],"expected_revision":s.revision()})).unwrap();
    s
}

/// The registry has a fixed rule order, with stable ids and titles, and a run reports the rules
/// in registry order with exact per-rule and overall totals.
#[test]
fn registry_order_is_fixed_and_runs_follow_it() {
    let ids = rules().iter().map(|rule| rule.id).collect::<Vec<_>>();
    assert_eq!(
        ids,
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
    assert_eq!(rules()[0].title, "No-connect and unconnected pins");
    assert_eq!(rules()[1].title, "Bus names and entries");
    assert_eq!(rules()[2].title, "Unmatched hierarchical labels");
    assert_eq!(rules()[3].title, "Undriven input nets");
    assert_eq!(rules()[4].title, "Conflicting drivers");
    assert_eq!(rules()[5].title, "Pin-type and interface conflicts");
    assert_eq!(rules()[6].title, "Voltage ratings");
    assert_eq!(rules()[7].title, "Capacitor polarity");
    assert_eq!(rules()[8].title, "Connected no-connect pins");
    assert_eq!(rules()[9].title, "Net name conflicts");
    assert_eq!(rules()[10].title, "Label name conflicts");
    let s = stub();
    let report = run(s.project().unwrap(), s.revision());
    assert_eq!(report.rules.iter().map(|run| run.rule).collect::<Vec<_>>(), ids);
    assert_eq!(report.rules[0].title, rules()[0].title);
    assert_eq!(report.rules[0].total_findings, 2);
    assert!(!report.rules[0].truncated);
    for (run, rule) in report.rules.iter().zip(rules()).skip(1) {
        assert_eq!(run.title, rule.title);
        assert_eq!(run.total_findings, 0);
        assert!(!run.truncated);
    }
    assert_eq!((report.total_findings, report.total_errors()), (2, 0), "an open pin and a dangling end are warnings");
    assert_eq!(report.project, s.project().unwrap().id());
    assert_eq!(report.revision, s.revision());
}

/// Two runs on one revision give byte-identical JSON, through the function and the command.
#[test]
fn runs_on_one_revision_are_byte_identical() {
    let mut s = stub();
    let first = serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap();
    let second = serde_json::to_vec(&run(s.project().unwrap(), s.revision())).unwrap();
    assert_eq!(first, second);
    let ran = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    let again = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(ran, again);
    let reply: Value = serde_json::from_slice(&ran).unwrap();
    assert_eq!(serde_json::to_vec(&reply["erc_report"]).unwrap(), serde_json::to_vec(&serde_json::from_slice::<Value>(&first).unwrap()).unwrap());
}

/// Oversized details outside the conflict rule must also fit the complete frame.
#[test]
fn erc_budget_counts_escaped_strings_and_retains_totals_across_detail_lists() {
    let s = stub();
    let mut report = run(s.project().unwrap(), s.revision());
    if let RuleResult::NoConnectCheck(check) = &mut report.rules[0].result {
        check.findings[0].key = "\n".repeat(budget::MAX_FRAME_BYTES / 2);
    }
    budget::fit(&mut report, budget::MAX_FRAME_BYTES);
    let check = report.no_connect().unwrap();
    assert!(check.truncated && report.rules[0].truncated);
    assert!(check.findings.is_empty() && check.wire_findings.is_empty());
    assert_eq!((check.total_findings, report.rules[0].total_findings, report.total_findings), (2, 2, 2));
    let frame = json!({"result": budget::current(&report)});
    assert!(serde_json::to_vec(&frame).unwrap().len() <= budget::MAX_FRAME_BYTES);
}

/// Findings in the ERC report keep the keys the focused check has always produced:
/// `<rule>/<part>/<terminal>` for pins and `<rule>/<junction>` for wire ends.
#[test]
fn report_findings_keep_the_existing_keys() {
    let s = stub();
    let p = s.project().unwrap();
    let symbol = &p.symbols()[0];
    let unwired = symbol.terminals()[1];
    let junction = p.wire_end_targets().next().unwrap().0.junction;
    let report = run(p, s.revision());
    let check = report.no_connect().unwrap();
    let keys = check.findings.iter().map(|f| f.key.clone()).chain(check.wire_findings.iter().map(|f| f.key.clone())).collect::<Vec<_>>();
    assert_eq!(keys, [format!("unconnected_pin/{}/{}", symbol.component_id(), unwired.number()), format!("dangling_wire/{junction}")]);
    let direct = p.check_no_connects(s.revision());
    let direct_keys = direct.findings.iter().map(|f| f.key.clone()).chain(direct.wire_findings.iter().map(|f| f.key.clone())).collect::<Vec<_>>();
    assert_eq!(keys, direct_keys);
    assert_eq!(serde_json::to_value(check).unwrap(), serde_json::to_value(&direct).unwrap());
}

/// `schematic.check_no_connects` still answers with exactly the bytes it always has. The
/// expected text is written out here; only the fixture's generated identities are filled in.
#[test]
fn check_no_connects_response_is_byte_compatible() {
    let mut s = stub();
    let p = s.snapshot().unwrap();
    let symbol = &p.symbols()[0];
    let unwired = symbol.terminals()[1];
    let at = p.terminal_position(unwired).unwrap();
    let (end, end_at) = p.wire_end_targets().next().unwrap();
    let sheet = text(&p.sheets().next().unwrap().target);
    let project = text(&p.id());
    let (part, terminal, symbol_id, wire) = (symbol.component_id(), unwired.number().to_owned(), symbol.id(), p.wires()[0].id());
    let revision = s.revision();
    let expected = format!(
        concat!(
            r#"{{"no_connect_check":{{"findings":[{{"appearances":[{{"at":{{"x_nm":{x},"y_nm":{y}}},"sheet":{sheet},"symbol":"{symbol_id}"}}],"#,
            r#""key":"unconnected_pin/{part}/{terminal}","rule":"unconnected_pin","severity":"warning","target":{{"part":"{part}","terminal":"{terminal}"}}}}],"#,
            r#""markers":[],"project":{project},"revision":{revision},"total_findings":2,"total_markers":0,"truncated":false,"#,
            r#""wire_findings":[{{"appearance":{{"at":{{"x_nm":{ex},"y_nm":{ey}}},"sheet":{sheet},"wire":"{wire}"}},"#,
            r#""key":"dangling_wire/{junction}","rule":"dangling_wire","severity":"warning","target":{{"junction":"{junction}"}}}}],"#,
            r#""wire_markers":[]}},"revision":{revision}}}"#
        ),
        x = at.x_nm,
        y = at.y_nm,
        ex = end_at.x_nm,
        ey = end_at.y_nm,
        junction = end.junction,
        // concat! output cannot capture identifiers implicitly.
        sheet = sheet,
        symbol_id = symbol_id,
        part = part,
        terminal = terminal,
        project = project,
        revision = revision,
        wire = wire,
    );
    let response = s.execute(CHECK, &json!({})).unwrap();
    assert_eq!(serde_json::to_string(&response).unwrap(), expected);
    assert_eq!(s.apply(CHECK, &json!({})).unwrap(), revision);
    assert!(Arc::ptr_eq(&p, &s.snapshot().unwrap()));
}

/// Serialize a fixture identity independently of the report under test.
fn text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap()
}

/// Running ERC changes no project data, history or revision. An edit makes the kept report
/// stale: the reply then carries no findings, only the revision it ran on and the rerun command.
/// A rerun is current again; Undo and Redo each make it stale, even when Redo restores the
/// same authored snapshot. Opening a project discards the report.
#[test]
fn a_run_is_read_only_and_goes_stale_after_an_edit() {
    let mut s = stub();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["revision"], revision);
    assert_eq!(ran["erc_report"]["total_findings"], 2);
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected, "no undo step or other session-visible change");
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(s.erc_report().unwrap().1, Status::Current);

    s.apply("project.rename", &json!({"name":"Changed"})).unwrap();
    let stale = json!({"revision":s.revision(),"status":"stale","report_revision":revision,"rerun":RUN});
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), stale);
    assert_eq!(s.erc_report().unwrap().1, Status::Stale);
    assert!(s.execute(REPORT, &json!({})).unwrap().get("erc_report").is_none());

    let after_edit = s.revision();
    let rerun = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(rerun["status"], "current");
    assert_eq!(rerun["erc_report"]["revision"], after_edit);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "stale", "Undo is a new revision");

    let after_undo = s.revision();
    let ran_after_undo = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(ran_after_undo["status"], "current");
    assert_eq!(ran_after_undo["erc_report"]["revision"], after_undo);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_ne!(s.revision(), after_edit, "Redo must not reuse the original edit revision");
    assert_eq!(
        s.execute(REPORT, &json!({})).unwrap(),
        json!({"revision":s.revision(),"status":"stale","report_revision":after_undo,"rerun":RUN}),
        "Redo keeps the last run but no longer exposes its findings"
    );

    s.open_snapshot(before);
    assert!(s.erc_report().is_none());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "not_run");
}

/// Closing a project immediately clears the kept ERC report before a new project opens.
#[test]
fn close_project_discards_erc_report_before_new_project() -> Result<(), CommandError> {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name": "First"}))?;
    let ran = s.execute(RUN, &json!({}))?;
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["revision"], s.revision());

    s.close_project();
    assert!(s.erc.is_none(), "close_project clears the kept ERC report immediately");
    assert!(s.erc_report().is_none());
    s.execute("project.new", &json!({"name": "Second"}))?;

    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    assert!(s.erc_report().is_none());
    Ok(())
}

/// Replacing the open project directly with `project.new` or `project.import_kicad_schematic`
/// (without `close_project`) discards the previous project's ERC report instead of leaking its
/// revision into the new project as stale.
#[test]
fn direct_project_new_and_kicad_import_discard_previous_erc_report() -> Result<(), CommandError> {
    const MINIMAL_KICAD_SCH: &str = r#"(kicad_sch (version 20231120) (uuid "aaaaaaaa-0000-4000-8000-000000000000") (lib_symbols))"#;
    let mut s = stub();
    let ran_first = s.execute(RUN, &json!({}))?;
    assert_eq!(ran_first["status"], "current");

    s.execute("project.new", &json!({"name": "Replacement"}))?;
    assert!(s.erc_report().is_none(), "project.new clears the previous project's ERC report");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));

    let ran_second = s.execute(RUN, &json!({}))?;
    assert_eq!(ran_second["status"], "current");

    s.execute(crate::kicad_import::IMPORT, &json!({"name": "Imported", "text": MINIMAL_KICAD_SCH}))?;
    assert!(s.erc_report().is_none(), "KiCad import clears the previous project's ERC report");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));
    Ok(())
}

/// Undoing across a project replacement never surfaces the newer project's ERC report on the
/// restored older project; redoing back to the project that ran ERC still reports that run stale.
#[test]
fn undo_across_project_replacement_hides_other_projects_erc_report() -> Result<(), CommandError> {
    let mut s = Session::default();
    s.execute("project.new", &json!({"name": "First"}))?;
    let first_id = s.project().unwrap().id();
    s.execute("project.new", &json!({"name": "Second"}))?;
    let second_id = s.project().unwrap().id();
    assert_ne!(first_id, second_id);

    let second_rev = s.revision();
    let ran = s.execute(RUN, &json!({}))?;
    assert_eq!(ran["status"], "current");

    s.apply("edit.undo", &json!({}))?;
    assert_eq!(s.project().unwrap().id(), first_id);
    assert!(s.erc_report().is_none(), "Undo into a different project must not leak the other project's report as stale");
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"not_run","rerun":RUN}));

    s.apply("edit.redo", &json!({}))?;
    assert_eq!(s.project().unwrap().id(), second_id);
    assert_eq!(s.execute(REPORT, &json!({}))?, json!({"revision":s.revision(),"status":"stale","report_revision":second_rev,"rerun":RUN}));
    Ok(())
}

/// Even if a report from a different project UUID remained cached, `Session::erc_report` refuses
/// to surface it as stale for the current project.
#[test]
fn erc_report_ignores_cached_report_from_another_project() -> Result<(), CommandError> {
    let mut first = Session::default();
    first.execute("project.new", &json!({"name": "First"}))?;
    first.execute(RUN, &json!({}))?;
    let foreign_report = first.erc_report().unwrap().0;

    let mut second = Session::default();
    second.execute("project.new", &json!({"name": "Second"}))?;
    second.erc = Some(foreign_report);

    assert!(second.erc_report().is_none());
    assert_eq!(second.execute(REPORT, &json!({}))?, json!({"revision":second.revision(),"status":"not_run","rerun":RUN}));
    Ok(())
}

/// Both commands need an open project and refuse unknown parameters, and a
/// refused run leaves the kept report, snapshot, revision and Undo/Redo history unchanged.
#[test]
fn erc_commands_need_a_project_and_reject_unknown_parameters() {
    let mut s = Session::default();
    for id in [RUN, REPORT] {
        let err = s.execute(id, &json!({})).unwrap_err();
        assert!(matches!(err, CommandError::Unavailable(ref m) if m.contains("no project is open")), "{id}: {err:?}");
    }
    let mut s = stub();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    let inspected = s.inspect();
    for id in [RUN, REPORT] {
        let err = s.execute(id, &json!({"extra":true})).unwrap_err();
        assert!(matches!(err, CommandError::InvalidParams(ref m) if m.contains("has no parameter `extra`")), "{id}: {err:?}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!(s.inspect(), inspected, "{id}: invalid-parameter refusal must not alter history");
    }
    assert!(s.erc_report().is_none(), "a refused run keeps no report");
    s.execute(RUN, &json!({})).unwrap();
    let (kept, _) = s.erc_report().unwrap();
    let err = s.execute(RUN, &json!({"extra":true})).unwrap_err();
    assert!(matches!(err, CommandError::InvalidParams(_)), "{err:?}");
    assert!(Arc::ptr_eq(&kept, &s.erc_report().unwrap().0), "a refused run never replaces the kept report");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
    assert_eq!(s.inspect(), inspected, "refused rerun leaves Undo/Redo history unchanged");
    s.apply("edit.undo", &json!({})).unwrap();
    assert!(s.project().unwrap().wires().is_empty(), "Undo reverts the last real edit, not a refused ERC call");
}

/// A run covers every sheet of the project and still leaves the revision, the document bytes
/// and the undo history unchanged: the next Undo reverts the last real edit, not the run.
#[test]
fn a_run_over_three_sheets_changes_no_revision_bytes_or_history() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for name in ["Second", "Third"] {
        s.apply(crate::sheets::CREATE_SHEET, &json!({"name":name,"expected_revision":s.revision()})).unwrap();
    }
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    assert_eq!(sheets.len(), 3);
    for sheet in &sheets {
        s.apply(PLACE_SYMBOL, &json!({"sheet":sheet.id(),"definition":"header-4","x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);
    let (report, _) = s.erc_report().unwrap();
    let check = report.no_connect().unwrap();
    assert_eq!(report.total_findings, 12, "four open header pins on each of three sheets");
    assert_eq!(ran["erc_report"]["total_findings"], 12);
    for sheet in &sheets {
        assert_eq!(check.findings.iter().filter(|finding| finding.appearances.iter().any(|at| at.sheet == *sheet)).count(), 4);
    }
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project().unwrap().check_no_connects(s.revision()).total_findings, 8, "Undo reverted the last placement, not the run");
}

/// Wire a library `no_connect`-type pin to a net: one error; unwire: none.
/// Running ERC stays read-only, repeatable, and leaves `schematic.check_no_connects` unchanged.
#[test]
fn wired_no_connect_pin_reports_one_error_and_unwiring_clears_it() {
    let mut s = nc_device_fixture();
    let (device_part, device_symbol, nc_pin, resistor_pin, nc_at, sheet) = {
        let p = s.project().unwrap();
        let device = &p.symbols()[0];
        let resistor = &p.symbols()[1];
        let nc_pin = device.terminals()[1];
        (device.component_id(), device.id(), nc_pin, resistor.terminals()[0], p.terminal_position(nc_pin).unwrap(), p.sheets().next().unwrap().target)
    };

    // Unwired no_connect-type pin produces zero findings in both rules.
    let initial = run(s.project().unwrap(), s.revision());
    let initial_nc = initial.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(initial_nc.total_findings, 0);
    assert!(initial_nc.findings.is_empty());
    assert!(!initial_nc.truncated);
    assert!(
        !initial.no_connect().unwrap().findings.iter().any(|f| f.target.part == device_part && f.target.terminal == "2"),
        "an unwired no_connect-type pin is not an unconnected_pin warning"
    );

    // Wire the no_connect-type pin to a net: exactly one error.
    s.apply(CONNECT_PINS, &json!({"from": nc_pin.inspect(), "to": resistor_pin.inspect(), "expected_revision": s.revision()})).unwrap();
    let before = s.snapshot().unwrap();
    let bytes = encode_documents(before.clone()).unwrap();
    let inspected = s.inspect();
    let revision = s.revision();
    let first = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    let second = serde_json::to_vec(&s.execute(RUN, &json!({})).unwrap()).unwrap();
    assert_eq!(first, second, "two runs on one revision serialize identically");
    assert_eq!(s.revision(), revision);
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), bytes);
    assert_eq!(s.inspect(), inspected);

    let (report, status) = s.erc_report().unwrap();
    assert_eq!(status, Status::Current);
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc_rule.total_findings, 1);
    assert!(!nc_rule.truncated);
    assert_eq!(nc_rule.findings.len(), 1);
    let finding = &nc_rule.findings[0];
    assert_eq!(finding.rule, "no_connect_pin_connected");
    assert_eq!(finding.severity, "error");
    assert_eq!(finding.key, format!("no_connect_pin_connected/{device_part}/2"));
    assert_eq!(finding.target, no_connect::Target { part: device_part.clone(), terminal: "2".into() });
    assert_eq!(finding.appearances.len(), 1);
    assert_eq!(finding.appearances[0].sheet, sheet);
    assert_eq!(finding.appearances[0].symbol, device_symbol);
    assert_eq!(finding.appearances[0].at, nc_at);

    // Focused no_connect check stays unchanged and does not emit no_connect_pin_connected.
    let focused = s.execute(CHECK, &json!({})).unwrap();
    assert!(!focused["no_connect_check"]["findings"].as_array().unwrap().iter().any(|f| f["rule"] == "no_connect_pin_connected"));

    // Unwire the no_connect-type pin: zero errors.
    let wire = s.project().unwrap().wires()[0].id();
    s.apply(DELETE_WIRE, &json!({"wire": wire, "expected_revision": s.revision()})).unwrap();
    s.execute(RUN, &json!({})).unwrap();
    let (cleared, _) = s.erc_report().unwrap();
    let cleared_nc = cleared.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(cleared_nc.total_findings, 0);
    assert!(cleared_nc.findings.is_empty());
}

/// Rerun both rules after each history transition and compare finding bytes, not session revisions.
#[test]
fn wired_nc_and_conflicting_names_follow_undo_redo_and_document_reopen() {
    fn rerun(s: &mut Session, expected_pins: usize, expected_names: usize) -> Vec<u8> {
        s.execute(RUN, &json!({})).unwrap();
        let (report, status) = s.erc_report().unwrap();
        assert_eq!(status, Status::Current);
        let pins = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
        let names = report.net_names().unwrap();
        assert_eq!(pins.findings.len(), expected_pins);
        assert_eq!(names.findings.len(), expected_names);
        serde_json::to_vec(&(&pins.findings, names)).unwrap()
    }

    let mut s = nc_device_fixture();
    let p = s.project().unwrap();
    let nc = p.symbols()[0].terminals()[1];
    let passive = p.symbols()[1].terminals()[0];
    s.apply(CONNECT_PINS, &json!({"from":nc.inspect(),"to":passive.inspect(),"expected_revision":s.revision()})).unwrap();
    let wired = rerun(&mut s, 1, 0);
    s.apply("edit.undo", &json!({})).unwrap();
    rerun(&mut s, 0, 0);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(rerun(&mut s, 1, 0), wired);

    for (pin, name) in [(nc, "A"), (passive, "B")] {
        let at = s.project().unwrap().terminal_position(pin).unwrap();
        let params = json!({"name":name,"style":"local","x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":s.revision()});
        s.apply(crate::net_labels::ADD, &params).unwrap();
    }
    let conflict = rerun(&mut s, 1, 1);
    s.apply("edit.undo", &json!({})).unwrap();
    rerun(&mut s, 1, 0);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(rerun(&mut s, 1, 1), conflict);

    let docs = encode_documents(s.snapshot().unwrap()).unwrap();
    s.open_snapshot(crate::persistence::decode_documents(&docs).unwrap());
    assert_eq!(s.execute(REPORT, &json!({})).unwrap()["status"], "not_run");
    assert_eq!(rerun(&mut s, 1, 1), conflict);
    let id = s.project().unwrap().net_labels()[1].object_id();
    s.apply(crate::net_labels::DELETE, &json!({"id":id,"expected_revision":s.revision()})).unwrap();
    rerun(&mut s, 1, 0);
}

/// `no_connect_pin_connected` uses each pin's selected alternate electrical type over its primary type.
#[test]
fn no_connect_pin_connected_uses_selected_alternate_type() {
    // Version 5 supports alternate functions and requires an integrated lead for each appearance.
    let mut symbol: Value = serde_json::from_str(NC_DEVICE_SYMBOL).unwrap();
    symbol["format"] = json!("pcbcraft-symbol/5");
    symbol["terminals"][0]["alternates"] = json!([{"name":"NC","electrical_type":"no_connect"}]);
    symbol["terminals"][1]["alternates"] = json!([{"name":"INPUT","electrical_type":"input"}]);
    for (pin, orientation) in [(0usize, "right"), (1, "left")] {
        symbol["units"][0]["pins"][pin]["appearance"] = json!({
            "orientation": orientation, "length_nm": 2_540_000, "style": "line",
            "show_name": true, "show_number": true, "name_height_nm": 1_000_000, "number_height_nm": 800_000
        });
    }
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, &symbol.to_string());
    place_nc_device(&mut s, &digest, 0, 0);
    let part = s.project().unwrap().symbols()[0].component_id();
    for (name, x_nm) in [("LEFT", -5_080_000), ("RIGHT", 5_080_000)] {
        s.apply(crate::net_labels::ADD, &json!({"name":name,"style":"local","x_nm":x_nm,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let assert_connected_nc_pin = |s: &Session, terminal: &str| {
        let report = run(s.project().unwrap(), s.revision());
        let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
        assert_eq!(nc.total_findings, 1);
        assert_eq!(nc.findings.iter().map(|f| f.target.terminal.as_str()).collect::<Vec<_>>(), [terminal]);
    };
    assert_connected_nc_pin(&s, "2");

    for (terminal, function) in [("1", "NC"), ("2", "INPUT")] {
        s.apply(crate::pin_functions::SET, &json!({"target":{"part":part,"terminal":terminal},"function":function,"expected_revision":s.revision()}))
            .unwrap();
    }
    assert_connected_nc_pin(&s, "1");
}

/// `no_connect_pin_connected` caps detailed findings at `MAX_FINDINGS` while keeping exact totals and truncation.
#[test]
fn no_connect_pin_connected_caps_details_but_counts_every_finding() {
    use no_connect::MAX_FINDINGS;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, NC_DEVICE_SYMBOL);
    let mut expected_keys = Vec::new();
    for i in 0..=MAX_FINDINGS as i64 {
        // Keep independent stubs clear of all other symbols and wires.
        let (x_nm, y_nm) = ((i % 16) * 25_400_000, (i / 16) * 25_400_000);
        place_nc_device(&mut s, &digest, x_nm, y_nm);
        let (part, pin) = {
            let last = s.project().unwrap().symbols().last().unwrap();
            (last.component_id(), last.terminals()[1])
        };
        s.apply(DRAW_WIRE, &json!({"from":pin.inspect(),"to":{"x_nm":x_nm+17_780_000,"y_nm":y_nm},"bends":[],"expected_revision":s.revision()}))
            .unwrap();
        expected_keys.push(format!("no_connect_pin_connected/{part}/2"));
        if expected_keys.len() == MAX_FINDINGS {
            let report = run(s.project().unwrap(), s.revision());
            let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
            assert_eq!((nc.total_findings, nc.findings.len(), nc.truncated), (MAX_FINDINGS, MAX_FINDINGS, false));
        }
    }
    let report = run(s.project().unwrap(), s.revision());
    let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!((nc.total_findings, nc.findings.len(), nc.truncated), (MAX_FINDINGS + 1, MAX_FINDINGS, true));
    assert!(report.rules.iter().find(|rule| rule.rule == NO_CONNECT_PIN_CONNECTED.id).unwrap().truncated);
    assert!(nc.findings.iter().map(|f| &f.key).eq(&expected_keys[..MAX_FINDINGS]));
}

/// Net labels and wire stubs also connect a `no_connect`-type pin, and an intentional no-connect
/// marker never suppresses `no_connect_pin_connected`.
#[test]
fn no_connect_pin_connected_covers_labels_stubs_and_never_suppressed_by_marker() {
    let mut s = nc_device_fixture();
    let (part, nc_pin, nc_at) = {
        let p = s.project().unwrap();
        let device = &p.symbols()[0];
        let nc_pin = device.terminals()[1];
        (device.component_id(), nc_pin, p.terminal_position(nc_pin).unwrap())
    };

    // Named contact directly on the no_connect-type pin triggers the error; deleting it clears it.
    s.apply(
        crate::net_labels::ADD,
        &json!({"name": "TEST_SIG", "style": "local", "x_nm": nc_at.x_nm, "y_nm": nc_at.y_nm, "expected_revision": s.revision()}),
    )
    .unwrap();
    let labeled = run(s.project().unwrap(), s.revision());
    assert_batched_report(&s, &labeled);
    assert_eq!(labeled.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 1);
    let label_id = s.project().unwrap().net_labels()[0].object_id();
    s.apply(crate::net_labels::DELETE, &json!({"id": label_id, "expected_revision": s.revision()})).unwrap();
    assert_eq!(run(s.project().unwrap(), s.revision()).rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 0);

    // Wire stub on the no_connect-type pin triggers the error, even if a no-connect marker is also set.
    s.apply(
        DRAW_WIRE,
        &json!({
            "from": nc_pin.inspect(),
            "to": {"x_nm": nc_at.x_nm + 12_700_000, "y_nm": nc_at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let target = no_connect::Target { part: part.clone(), terminal: "2".into() };
    s.apply(no_connect::SET, &json!({"target": target, "marked": true, "expected_revision": s.revision()})).unwrap();
    let report = run(s.project().unwrap(), s.revision());
    assert!(
        report.no_connect().unwrap().findings.iter().any(|f| f.rule == "no_connect_connected" && f.target.part == part && f.target.terminal == "2"),
        "marker conflict is still reported by the no_connect rule"
    );
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_batched_report(&s, &report);
    assert_eq!(nc_rule.total_findings, 1, "a no-connect marker never suppresses no_connect_pin_connected");
    assert_eq!(nc_rule.findings[0].severity, "error");
}

/// A declared shared symbol contact is electrical even without a wire or a name.
#[test]
fn no_connect_pin_connected_counts_shared_symbol_contact_without_a_wire() {
    let mut symbol: Value = serde_json::from_str(NC_DEVICE_SYMBOL).unwrap();
    symbol["format"] = json!(crate::library::SYMBOL_FORMAT_V7);
    let at = symbol["units"][0]["pins"][1]["at_nm"].clone();
    symbol["units"][0]["pins"][0]["at_nm"] = at;
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, &symbol.to_string());
    place_nc_device(&mut s, &digest, 0, 0);
    let project = s.project().unwrap();
    assert!(project.wires().is_empty());
    let part = project.symbols()[0].component_id();
    let ran = s.execute(RUN, &json!({})).unwrap();
    let (report, _) = s.erc_report().unwrap();
    let nc = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc.total_findings, 1);
    assert_eq!(nc.findings[0].key, format!("no_connect_pin_connected/{part}/2"));
    assert_eq!(ran["erc_report"]["rules"][0]["result"]["no_connect_check"], s.execute(CHECK, &json!({})).unwrap()["no_connect_check"]);
    assert!(report.no_connect().unwrap().findings.iter().any(|f| f.rule == "unconnected_pin" && f.target.part == part && f.target.terminal == "1"));
    assert_batched_report(&s, &report);
}

/// A wired `no_connect`-type pin on a non-root sheet is reported with that sheet's target and coordinates.
#[test]
fn no_connect_pin_connected_checks_all_sheets() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    s.execute(
        "library.load_source",
        &json!({
            "source": "erc-nc",
            "documents": {
                "library.json": NC_DEVICE_LIBRARY,
                "symbols/nc-device.json": NC_DEVICE_SYMBOL,
            }
        }),
    )
    .unwrap();
    let definition = s.libraries().symbol("erc-nc", "nc-device", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name": "Aux", "expected_revision": s.revision()})).unwrap();
    let aux = s.project().unwrap().sheets().nth(1).unwrap().target;
    s.apply(
        PLACE_SYMBOL,
        &json!({
            "sheet": aux.id(),
            "library": "erc-nc",
            "definition": "nc-device",
            "definition_revision": 1,
            "definition_digest": digest,
            "x_nm": 0,
            "y_nm": 0,
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let (nc_pin, nc_at) = {
        let view = s.project().unwrap().for_sheet(aux).unwrap();
        let nc_pin = view.symbols()[0].terminals()[1];
        (nc_pin, view.terminal_position(nc_pin).unwrap())
    };
    s.apply(
        DRAW_WIRE,
        &json!({
            "sheet": aux.id(),
            "from": nc_pin.inspect(),
            "to": {"x_nm": nc_at.x_nm + 12_700_000, "y_nm": nc_at.y_nm},
            "bends": [],
            "expected_revision": s.revision()
        }),
    )
    .unwrap();
    let report = run(s.project().unwrap(), s.revision());
    let nc_rule = report.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap();
    assert_eq!(nc_rule.total_findings, 1);
    assert_batched_report(&s, &report);
    assert_eq!(nc_rule.findings[0].appearances[0].sheet, aux);
    assert_eq!(nc_rule.findings[0].appearances[0].at, nc_at);
}

/// Compare editor batches with the independent whole-project graph on the same snapshot.
pub(super) fn assert_batched_report(s: &Session, expected: &Report) {
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(text(&job.take_report().unwrap()), text(expected));
}

/// Build a single-unit wide symbol with `pin_count` `no_connect` terminals on two sides.
fn wide_nc_symbol(pin_count: usize) -> String {
    let half = pin_count / 2;
    let mut terminals = Vec::with_capacity(pin_count);
    let mut pins = Vec::with_capacity(pin_count);
    for i in 0..pin_count {
        let id = (i + 1).to_string();
        let (x, row) = if i < half { (-5_080_000i64, i as i64) } else { (5_080_000i64, (i - half) as i64) };
        let y = (row - (half as i64 / 2)) * 2_540_000;
        terminals.push(json!({"id": id, "electrical_type": "no_connect"}));
        pins.push(json!({"terminal": (i + 1).to_string(), "at_nm": [x, y]}));
    }
    json!({
        "format": crate::library::SYMBOL_FORMAT_V7,
        "id": "nc-device",
        "revision": 1,
        "name": "Wide no-connect device",
        "reference_prefix": "U",
        "default_value": "U",
        "terminals": terminals,
        "units": [{
            "id": "main",
            "drawing": [{"type": "rect", "min_nm": [-2_540_000, -2_540_000], "max_nm": [2_540_000, 2_540_000]}],
            "pins": pins,
        }]
    })
    .to_string()
}

/// Index each sheet identity once and probe exactly one child record per block across contacts,
/// bus, and hierarchy-pairing stages, plus individual index retirements (4 * 64 + 3 * 63 = 445).
#[test]
fn hierarchical_erc_steps_index_and_probe_each_child_once() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let root = s.project().unwrap().sheet_target();
    for i in 1..64 {
        s.apply(
            crate::hierarchy::CREATE_CHILD,
            &json!({"sheet":root.id(),"name":format!("Child {i}"),"x_nm":0,"y_nm":0,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let mut job = s.prepare_erc(&json!({})).unwrap();
    let mut visits = 0;
    loop {
        batch::OBSERVED.set(0);
        let done = job.step(1);
        assert!(batch::OBSERVED.get() <= 1);
        visits += batch::OBSERVED.get();
        if done {
            break;
        }
    }
    // 64 sheet index + 63 child probes (Contacts::build), 64 empty sheet checks (BusWork),
    // 64 sheet scans + 63 placed-block probes + 64 label scans (HierarchyPairingWork),
    // and 64 + 63 individual index retirements.
    assert_eq!(visits, 4 * 64 + 3 * 63);
    assert_eq!(text(&job.take_report().unwrap()), text(&run(s.project().unwrap(), s.revision())));
}

/// A cold wide part, populated wire ends and their junction findings all yield between
/// input records, including during setup. Cancel after work starts, not merely before it.
#[test]
fn cold_wired_erc_honors_one_record_steps_and_mid_run_cancel() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, &wide_nc_symbol(128));
    place_nc_device(&mut s, &digest, 0, 0);
    for i in 0..8 {
        let project = s.project().unwrap();
        let pin = project.symbols()[0].terminals()[i];
        let at = project.terminal_position(pin).unwrap();
        s.apply(
            DRAW_WIRE,
            &json!({"from":pin.inspect(), "to":{"x_nm":at.x_nm-12_700_000,"y_nm":at.y_nm}, "bends":[], "expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let mut source = s.prepare_erc(&json!({})).unwrap().source().clone();
    Arc::make_mut(&mut source.snapshot).named_graph = Arc::default();
    let mut job = ErcJob::new(source.clone());
    let mut observed = 0;
    loop {
        batch::OBSERVED.set(0);
        let ready = job.step(1);
        let count = batch::OBSERVED.get();
        assert!(count <= 1, "one step consumed {count} symbol, pin, wire-end or junction records");
        observed += count;
        assert!(source.snapshot.named_graph.get().is_none(), "a step built the full cold graph");
        if ready {
            break;
        }
    }
    assert!(observed >= 4 * 128 + 16 + 8);
    let report = job.take_report().unwrap();
    assert_eq!(report.no_connect().unwrap().wire_findings.len(), 8);
    assert_eq!(text(&report), text(&run(s.project().unwrap(), s.revision())));

    let before = s.snapshot().unwrap();
    let history = s.inspect();
    let mut partial = s.prepare_erc(&json!({})).unwrap();
    assert!(!partial.step(64));
    assert!(partial.pin_visits() > 0);
    assert!(partial.run_cancellable(&AtomicBool::new(true)).is_none());
    assert!(s.erc_report().is_none());
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.inspect(), history);
}

/// Wide symbols index placed unit terminals once instead of rescanning unit pin definitions per
/// pin: total pin visits stay strictly linear in `parts * pins`, batched `ErcJob` matches `run`
/// byte-for-byte, cooperative cancellation stops cleanly, and stale publication is refused.
#[test]
fn no_connect_pin_connected_wide_symbol_work_is_linear_and_cancellable() {
    const PARTS: usize = 64;
    const PINS: usize = 128;
    const TOTAL_PINS: usize = PARTS * PINS;

    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let digest = load_nc_device(&mut s, &wide_nc_symbol(PINS));
    for idx in 0..PARTS {
        let col = (idx % 16) as i64 - 8;
        let row = (idx / 16) as i64 - 2;
        place_nc_device(&mut s, &digest, col * 50_800_000, row * 203_200_000);
    }
    let project = s.project().unwrap();
    assert_eq!(project.components.len(), PARTS);
    assert!(project.wires().is_empty());

    let mut interrupted = s.prepare_erc(&json!({})).unwrap();
    while interrupted.progress().completed < 2 {
        assert!(!interrupted.step(256));
    }
    let pins_at_abort = interrupted.pin_visits();
    interrupted.discard();
    let mut released = 0;
    loop {
        batch::OBSERVED.set(0);
        let done = interrupted.step(1);
        assert!(batch::OBSERVED.get() <= 1);
        released += batch::OBSERVED.get();
        if done {
            break;
        }
    }
    assert_eq!(released, TOTAL_PINS + PARTS + 1, "all pins, placements and sheet identity retired incrementally");
    assert_eq!(interrupted.pin_visits(), pins_at_abort, "discard must skip remaining evaluation");
    assert!(interrupted.take_report().is_none());

    let mut job = s.prepare_erc(&json!({})).unwrap();
    let mut steps = 0usize;
    while !job.step(256) {
        steps += 1;
    }
    assert!(steps > 1, "large wide-symbol schematic must advance across multiple bounded batches");
    assert_eq!(
        job.pin_visits(),
        4 * TOTAL_PINS,
        "expected contact preparation, placement index and two rule passes ({}), never quadratic pin scans ({})",
        4 * TOTAL_PINS,
        PARTS * PINS * (PINS + 1) / 2
    );
    let batched = job.take_report().unwrap();
    assert_eq!(batched.total_findings, 0);
    let sync = run(s.project().unwrap(), s.revision());
    assert_eq!(serde_json::to_vec(&batched).unwrap(), serde_json::to_vec(&sync).unwrap(), "batched ErcJob must match synchronous run byte-for-byte");

    // Batched evaluation with findings across batch boundaries also matches synchronous run bytes.
    let mut findings_session = Session::default();
    findings_session.apply("project.new", &json!({})).unwrap();
    let nc_digest = load_nc_device(&mut findings_session, NC_DEVICE_SYMBOL);
    for idx in 0..4i64 {
        let x_nm = idx * 25_400_000;
        place_nc_device(&mut findings_session, &nc_digest, x_nm, 0);
        let pin = findings_session.project().unwrap().symbols().last().unwrap().terminals()[1];
        findings_session
            .apply(
                DRAW_WIRE,
                &json!({"from": pin.inspect(), "to": {"x_nm": x_nm + 12_700_000, "y_nm": 0}, "bends": [], "expected_revision": findings_session.revision()}),
            )
            .unwrap();
    }
    let mut findings_job = findings_session.prepare_erc(&json!({})).unwrap();
    let mut finding_steps = 0usize;
    while !findings_job.step(4) {
        finding_steps += 1;
    }
    assert!(finding_steps > 1, "small step budget must cross batch boundaries while collecting findings");
    let batched_findings = findings_job.take_report().unwrap();
    assert_eq!(batched_findings.rule_pin_findings(NO_CONNECT_PIN_CONNECTED.id).unwrap().total_findings, 4);
    assert!(batched_findings.no_connect().unwrap().total_findings > 0);
    let sync_findings = run(findings_session.project().unwrap(), findings_session.revision());
    assert!(batched_findings.total_errors() >= 4, "connected no-connect pins must count as errors");
    assert_eq!(batched_findings.total_errors(), sync_findings.total_errors(), "batched ErcJob total_errors must match synchronous run");
    assert_eq!(
        serde_json::to_vec(&batched_findings).unwrap(),
        serde_json::to_vec(&sync_findings).unwrap(),
        "batched ErcJob with findings across batch boundaries must match synchronous run byte-for-byte"
    );

    // Cooperative cancellation leaves session state and kept report untouched.
    let cancel = AtomicBool::new(true);
    let cancelled = s.prepare_erc(&json!({})).unwrap().run_cancellable(&cancel);
    assert!(cancelled.is_none());
    assert!(s.erc_report().is_none());

    // Publishing a completed report after an intervening edit must fail with StaleRevision
    // without touching the kept report, snapshot, revision or Undo history.
    let mut stale_job = s.prepare_erc(&json!({})).unwrap();
    let stale_source = stale_job.source().clone();
    while !stale_job.step(256) {}
    let stale_report = Arc::new(stale_job.take_report().unwrap());
    s.apply("project.rename", &json!({"name": "Edited before publish"})).unwrap();
    let after_edit = s.snapshot().unwrap();
    let edit_rev = s.revision();
    let edit_inspected = s.inspect();
    let err = s.publish_erc(&stale_source, stale_report).unwrap_err();
    assert!(matches!(err, CommandError::StaleRevision { current } if current == edit_rev), "{err:?}");
    assert!(s.erc_report().is_none(), "stale ERC report must never publish");
    assert!(Arc::ptr_eq(&after_edit, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), edit_rev);
    assert_eq!(s.inspect(), edit_inspected);
}

/// Keyed component lookup resolves canonical component IDs directly and rejects malformed spellings.
#[test]
fn component_by_id_resolves_canonical_ids_and_rejects_malformed_spellings() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for x in 0..3 {
        s.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":x * 10_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    }
    let project = s.project().unwrap();
    let parts: Vec<_> = project.components().collect();
    assert_eq!(parts.len(), 3);
    for part in &parts {
        let found = project.component_by_id(&part.id()).expect("canonical component ID resolves");
        assert_eq!(found.id(), part.id());
        assert_eq!(found.reference(), part.reference());
    }
    for invalid in ["", "component-0", "component-01", "component-99999", "symbol-1", "component-abc"] {
        assert!(project.component_by_id(invalid).is_none(), "{invalid:?} must not resolve");
    }
}

/// `schematic.run_erc` reaches `unmatched_hierarchical_label` through the shared ERC entry point
/// for a label on an unparented sheet and clears it once the sheet is placed on a parent.
#[test]
fn run_erc_reports_unmatched_hierarchical_label_and_clears_when_placed() {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    let main = s.project().unwrap().sheet_target();
    s.apply(crate::sheets::CREATE_SHEET, &json!({"name": "Sub", "expected_revision": s.revision()})).unwrap();
    let sub = s.project().unwrap().sheets().find(|sheet| sheet.name == "Sub").unwrap().target;
    s.apply(
        crate::hierarchy::ADD_LABEL,
        &json!({"sheet": sub.id(), "name": "CLK", "direction": "input", "x_nm": 5_080_000, "y_nm": 2_540_000, "expected_revision": s.revision()}),
    )
    .unwrap();

    let revision = s.revision();
    let ran = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(s.revision(), revision);
    assert_eq!(s.execute(REPORT, &json!({})).unwrap(), ran);
    assert_eq!(ran["status"], "current");
    assert_eq!(ran["erc_report"]["total_findings"], 1);
    let rule = &ran["erc_report"]["rules"][2];
    assert_eq!(rule["rule"], "hierarchy_pairing");
    assert_eq!(rule["title"], "Unmatched hierarchical labels");
    assert_eq!(rule["total_findings"], 1);
    let finding = &rule["result"]["hierarchy_pairing"]["findings"][0];
    assert_eq!(finding["rule"], hierarchy_pairing::UNMATCHED_HIERARCHICAL_LABEL);
    assert_eq!(finding["severity"], "error");
    assert_eq!(finding["name"], "CLK");
    assert_eq!(finding["child"]["sheet"]["path"], "Sub");
    assert!(finding.get("parent").is_none());

    // Cooperative ErcJob produces byte-identical hierarchy_pairing output.
    let mut job = s.prepare_erc(&json!({})).unwrap();
    while !job.step(1) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), ran["erc_report"]);

    s.apply(
        crate::hierarchy::PLACE_SHEET,
        &json!({"sheet": main.id(), "child": sub.id(), "x_nm": 10_160_000, "y_nm": 0, "expected_revision": s.revision()}),
    )
    .unwrap();
    let after = s.execute(RUN, &json!({})).unwrap();
    assert_eq!(after["erc_report"]["total_findings"], 0);
    assert_eq!(after["erc_report"]["rules"][2]["total_findings"], 0);
}

/// Shared ERC stays deterministic and keeps exact totals under detail capping at the full
/// 64-sheet, 4,096-symbol schematic capacity with a single 4,096-pin global net.
#[test]
fn run_at_schematic_limits_preserves_exact_totals_and_determinism() {
    use crate::{CONNECT_PINS, clipboard, net_labels, selection::Selection, sheets::CREATE_SHEET};

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"ERC schematic limits"})).unwrap();
    let root = s.project().unwrap().sheet_target();
    for i in 0..64i64 {
        let params = json!({
            "sheet": root.id(),
            "definition": "resistor",
            "x_nm": (i % 32) * 12_700_000,
            "y_nm": (i / 32) * 12_700_000,
            "expected_revision": s.revision(),
        });
        s.apply(PLACE_SYMBOL, &params).unwrap();
    }
    let root_symbols: Vec<_> = s.project().unwrap().symbols().iter().map(|symbol| symbol.id()).collect();
    for pair in root_symbols.windows(2) {
        let params = json!({
            "sheet": root.id(),
            "from": {"symbol": pair[0], "terminal": "1"},
            "to": {"symbol": pair[1], "terminal": "1"},
            "expected_revision": s.revision(),
        });
        s.apply(CONNECT_PINS, &params).unwrap();
    }
    let copied = {
        let project = s.project().unwrap();
        let items = Selection {
            symbols: project.symbols().iter().map(|symbol| symbol.id()).collect(),
            wires: project.wires().iter().map(|wire| wire.id()).collect(),
            ..Selection::default()
        };
        s.execute(clipboard::COPY, &json!({"items": items, "expected_revision": s.revision()})).unwrap()["clipboard"].as_str().unwrap().to_owned()
    };
    for sheet_num in 2..=64 {
        s.apply(CREATE_SHEET, &json!({"name": format!("Sheet {sheet_num}"), "expected_revision": s.revision()})).unwrap();
    }
    let sheets: Vec<_> = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    assert_eq!(sheets.len(), 64);
    for &sheet in &sheets[1..] {
        let params = json!({"text": copied, "sheet": sheet.sheet.to_string(), "x_nm": 0, "y_nm": 0, "expected_revision": s.revision()});
        s.apply(clipboard::PASTE, &params).unwrap();
    }
    for &sheet in &sheets {
        let pin1 = {
            let project = s.project().unwrap();
            let view = project.for_sheet(sheet).unwrap();
            view.terminal_position(view.symbols()[0].terminals()[0]).unwrap()
        };
        let params = json!({
            "sheet": sheet.id(),
            "name": "PERF_SHARED",
            "style": "global",
            "x_nm": pin1.x_nm,
            "y_nm": pin1.y_nm,
            "expected_revision": s.revision(),
        });
        s.apply(net_labels::ADD, &params).unwrap();
    }

    let project = s.snapshot().unwrap();
    let revision = s.revision();
    assert_eq!(project.sheets().len(), 64);
    assert_eq!(project.all_symbols().count(), 4096);
    assert_eq!(project.components().count(), 4096);
    assert_eq!(project.borrowed_electrical_connectivity().nets.iter().map(Vec::len).max(), Some(4096));

    let first = run(&project, revision);
    let second = run(&project, revision);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(first.total_findings, 4096);
    assert_eq!(first.total_errors(), 0);
    assert_eq!(first.rules.len(), rules().len());
    assert_eq!(first.rules[0].rule, "no_connect");
    assert_eq!(first.rules[0].total_findings, 4096);
    assert!(first.rules[0].truncated);
    let check = first.no_connect().unwrap();
    assert_eq!(check.findings.len(), 256);
    assert!(check.wire_findings.is_empty());
}
