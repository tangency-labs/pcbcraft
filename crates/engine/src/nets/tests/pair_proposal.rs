use super::*;
use crate::{CommandError, SessionScope, hierarchy, net_labels};

/// Use the ordinary label and promotion commands to create separate named singleton nets.
fn named_nets(names: &[&str]) -> (Session, Vec<Uuid>) {
    let (mut session, _) = circuit(0, false);
    let mut ids = Vec::new();
    for (index, name) in names.iter().enumerate() {
        apply(&mut session, net_labels::ADD, json!({"name":name,"style":"local","x_nm":index*2_540_000,"y_nm":0}));
        let label = session.project().unwrap().net_labels().last().unwrap().id;
        ids.push(promote(&mut session, &json!({"net_label":format!("net-label-{label}")})));
    }
    (session, ids)
}

/// Suggestions carry the original ordered IDs, and near misses explain why they were skipped.
/// Reading the same revision twice changes neither saved bytes nor the next Undo.
#[test]
fn four_pairs_and_two_skips_are_read_only() {
    let (mut session, ids) = named_nets(&["CLK_P", "CLK_N", "D+", "D-", "RX_DP", "RX_DN", "TX_P", "TX_N", "MISS_N", "LOCK_P", "FREE"]);
    let before_pair_creation = encode_documents(session.snapshot().unwrap()).unwrap();
    apply(&mut session, CREATE_PAIR, json!({"pair":new_pair_id().unwrap(),"name":"Owned","positive":ids[9],"negative":ids[10]}));
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let params = json!({"expected_revision":revision});
    let report = session.execute(PROPOSE_PAIRS, &params).unwrap();
    let pairs = report["pair_proposal"]["pairs"].as_array().unwrap();
    let skipped = report["pair_proposal"]["skipped"].as_array().unwrap();
    assert_eq!(report["revision"], revision);
    assert_eq!(pairs.len(), 4);
    for (index, (name, pattern)) in [("CLK", ["_P", "_N"]), ("D", ["+", "-"]), ("RX", ["_DP", "_DN"]), ("TX", ["_P", "_N"])].into_iter().enumerate() {
        assert_eq!(pairs[index], json!({"name":name,"positive":ids[2*index],"negative":ids[2*index+1],"pattern":pattern}));
    }
    assert_eq!(skipped.len(), 2);
    for (row, id, reason) in [(&skipped[0], ids[9], "already_paired"), (&skipped[1], ids[8], "missing_partner")] {
        assert_eq!(row["net"], json!(id));
        assert_eq!(row["reason"], reason);
    }
    assert_eq!(session.execute(PROPOSE_PAIRS, &params).unwrap(), report);
    assert_eq!(session.revision(), revision);
    assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
    assert_eq!(session.apply(PROPOSE_PAIRS, &params).unwrap_err().code().as_str(), "unavailable");
    apply(&mut session, "edit.undo", json!({}));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before_pair_creation);
}

/// A read-only reviewer gets the same suggestions as an editing host opened on the same
/// snapshot, and still cannot apply the query; the project stays untouched.
#[test]
fn read_only_session_reviews_pair_suggestions() {
    let (session, ids) = named_nets(&["CLK_P", "CLK_N", "MISS_N"]);
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    let params = json!({"expected_revision":reader.revision()});
    let report = reader.execute(PROPOSE_PAIRS, &params).unwrap();
    assert_eq!(report, control.execute(PROPOSE_PAIRS, &params).unwrap());
    assert_eq!(report["pair_proposal"]["pairs"], json!([{"name":"CLK","positive":ids[0],"negative":ids[1],"pattern":["_P","_N"]}]));
    assert_eq!(report["pair_proposal"]["skipped"][0]["reason"], "missing_partner");
    assert_eq!(reader.apply(PROPOSE_PAIRS, &params).unwrap_err().code().as_str(), "unavailable");
    assert!(Arc::ptr_eq(&reader.snapshot().unwrap(), &project));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

#[test]
fn proposal_resolves_global_names_on_the_declaring_page() {
    let (mut session, _) = circuit(0, false);
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Second sheet"}));
    let other = session.project().unwrap().sheets().nth(1).unwrap().target;
    for (sheet, names) in [(root, ["SER_${#}_P", "CLK_2_P", "${UNKNOWN}_P"]), (other, ["SER_${#}_N", "CLK_${#}_N", "${UNKNOWN}_N"])] {
        for (i, name) in names.into_iter().enumerate() {
            apply(&mut session, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":"global","x_nm":i*2_540_000,"y_nm":0}));
        }
    }
    let report = session.execute(PROPOSE_PAIRS, &json!({"expected_revision":session.revision()})).unwrap();
    let pairs = report["pair_proposal"]["pairs"].as_array().unwrap();
    assert_eq!(pairs.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["${UNKNOWN}", "CLK_2"]);
    let skipped = report["pair_proposal"]["skipped"].as_array().unwrap();
    assert_eq!(skipped.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["SER_1_P", "SER_2_N"]);
    assert!(skipped.iter().all(|row| row["reason"] == "missing_partner"));
}

/// Local declarations match within an occurrence. A redundant local spelling on a global
/// net does not suppress its unique global partner or hide a distinct local competitor.
#[test]
fn proposal_uses_authored_sheet_and_global_scopes() {
    let (mut session, _) = circuit(0, false);
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, crate::sheets::CREATE_SHEET, json!({"name":"Second sheet"}));
    let other = session.project().unwrap().sheets().nth(1).unwrap().target;
    for (sheet, names) in [(root, ["TX_P", "TX_N", "CROSS_P", "WIDE_P"]), (other, ["TX_P", "TX_N", "CROSS_N", "WIDE_N"])] {
        for (i, name) in names.into_iter().enumerate() {
            let style = if i == 3 { "global" } else { "local" };
            apply(&mut session, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":i*2_540_000,"y_nm":0}));
        }
    }
    apply(&mut session, net_labels::ADD, json!({"sheet":root.id(),"name":"WIDE_P","style":"local","x_nm":10_160_000,"y_nm":0}));
    let report = session.execute(PROPOSE_PAIRS, &json!({"expected_revision":session.revision()})).unwrap();
    let pairs = report["pair_proposal"]["pairs"].as_array().unwrap();
    assert_eq!(pairs.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["TX", "TX", "WIDE"]);
    let project = session.project().unwrap();
    let occurrence = |id: &Value| project.net_registry.record(serde_json::from_value(id.clone()).unwrap()).unwrap().primary.occurrence;
    let local: std::collections::BTreeSet<_> = pairs[..2]
        .iter()
        .map(|row| {
            let p = occurrence(&row["positive"]);
            assert_eq!(p, occurrence(&row["negative"]));
            p
        })
        .collect();
    assert_eq!(local, [project.sheet_occurrence(root).unwrap().id, project.sheet_occurrence(other).unwrap().id].into());
    assert_ne!(occurrence(&pairs[2]["positive"]), occurrence(&pairs[2]["negative"]));
    let skipped = report["pair_proposal"]["skipped"].as_array().unwrap();
    assert_eq!(skipped.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["CROSS_N", "CROSS_P"]);
    assert!(skipped.iter().all(|row| row["reason"] == "missing_partner"));

    apply(&mut session, net_labels::ADD, json!({"sheet":root.id(),"name":"WIDE_N","style":"local","x_nm":12_700_000,"y_nm":0}));
    let report = session.execute(PROPOSE_PAIRS, &json!({"expected_revision":session.revision()})).unwrap();
    let pairs = report["pair_proposal"]["pairs"].as_array().unwrap();
    assert_eq!(pairs.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["TX", "TX"]);
    let skipped = report["pair_proposal"]["skipped"].as_array().unwrap();
    let wide: Vec<_> = skipped.iter().filter(|row| row["name"].as_str().unwrap().starts_with("WIDE_")).collect();
    assert_eq!(wide.iter().map(|row| row["name"].as_str().unwrap()).collect::<Vec<_>>(), ["WIDE_N", "WIDE_N", "WIDE_P"]);
    assert!(wide.iter().all(|row| row["reason"] == "ambiguous_match"));
    assert_ne!(wide[0]["net"], wide[1]["net"]);
}

/// A hierarchical pair bridging parent and child sheets with the same spelling proposes one
/// pair rather than flagging a false cross-occurrence ambiguity.
#[test]
fn hierarchical_port_pair_bridging_sheets_proposes_once() {
    let (mut session, _) = circuit(0, false);
    let root = session.project().unwrap().sheet_target();
    apply(&mut session, hierarchy::CREATE_CHILD, json!({"sheet":root.id(),"name":"Child","x_nm":25_400_000,"y_nm":0}));
    let child = session.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    for (i, name) in ["H_P", "H_N"].into_iter().enumerate() {
        apply(&mut session, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":"bidirectional","x_nm":0,"y_nm":i*5_080_000}));
    }
    let block = session.project().unwrap().for_sheet(root).unwrap().subsheets[0].clone();
    let pins: Vec<_> =
        session.project().unwrap().for_sheet(root).unwrap().sheet_pins(&block).map(|pin| (pin.label.id, pin.label.name.clone(), pin.at)).collect();
    assert_eq!(pins.len(), 2);
    for (pin_id, name, at) in pins {
        apply(&mut session, net_labels::ADD, json!({"sheet":root.id(),"name":name,"style":"local","x_nm":at.x_nm - 5_080_000,"y_nm":at.y_nm}));
        let label = session.project().unwrap().for_sheet(root).unwrap().net_labels().last().unwrap().id;
        apply(
            &mut session,
            crate::DRAW_WIRE,
            json!({"sheet":root.id(),"from":{"net_label":format!("net-label-{label}")},"to":{"sheet_pin":format!("label-{pin_id}")},"bends":[]}),
        );
        apply(&mut session, PROMOTE, json!({"sheet":root.id(),"anchor":{"net_label":format!("net-label-{label}")}}));
    }
    let report = session.execute(PROPOSE_PAIRS, &json!({"expected_revision":session.revision()})).unwrap();
    let pairs = report["pair_proposal"]["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0]["name"], "H");
    assert_eq!(report["pair_proposal"]["skipped"], json!([]));
}

/// A custom pair replaces the defaults; incomplete, overlapping, control, whitespace and
/// oversized suffixes (counted in Unicode scalars) fail without altering revision or state.
/// The published contract matches runtime validation for suffixes, revision tokens and stems.
#[test]
fn custom_suffixes_and_contract_match_runtime_validation() {
    let max_stem = "S".repeat(MAX_PAIR_NAME_CHARS - 2);
    let max_pos = format!("{max_stem}_P");
    let max_neg = format!("{max_stem}_N");
    let (mut session, ids) = named_nets(&["Data.POS", "Data.NEG", "CLK_P", "CLK_N", &max_pos, &max_neg, "PAD _P", "PAD _N"]);
    let (p, n) = (ids[0], ids[1]);
    let revision = session.revision();

    let default_report = session.execute(PROPOSE_PAIRS, &json!({"expected_revision":revision})).unwrap();
    let pairs = default_report["pair_proposal"]["pairs"].as_array().unwrap();
    assert!(pairs.iter().any(|row| row["name"] == max_stem));
    assert!(!pairs.iter().any(|row| row["name"] == "PAD "));
    let skipped = default_report["pair_proposal"]["skipped"].as_array().unwrap();
    assert_eq!(skipped.iter().filter(|row| row["reason"] == "invalid_pair_name").count(), 2, "trailing-space stems are invalid_pair_name");

    let mut params = json!({"expected_revision":revision,"positive_suffix":".POS","negative_suffix":".NEG"});
    let report = session.execute(PROPOSE_PAIRS, &params).unwrap();
    assert_eq!(report["pair_proposal"], json!({"pairs":[{"name":"Data","positive":p,"negative":n,"pattern":[".POS",".NEG"]}],"skipped":[]}));
    for suffix in ["", "POS", " .NEG", ".NEG\u{00a0}", "\u{2000}.NEG", "\n", "\u{007f}N"] {
        params["negative_suffix"] = json!(suffix);
        assert_eq!(session.execute(PROPOSE_PAIRS, &params).unwrap_err().code().as_str(), "invalid_params", "{suffix:?}");
    }
    params["negative_suffix"] = json!("Ω".repeat(MAX_SUFFIX_CHARS));
    assert!(session.execute(PROPOSE_PAIRS, &params).is_ok());
    params["negative_suffix"] = json!("Ω".repeat(MAX_SUFFIX_CHARS + 1));
    assert_eq!(session.execute(PROPOSE_PAIRS, &params).unwrap_err().code().as_str(), "invalid_params");
    assert_eq!(
        session.execute(PROPOSE_PAIRS, &json!({"expected_revision":revision,"positive_suffix":".POS"})).unwrap_err().code().as_str(),
        "invalid_params"
    );
    assert_eq!(
        session.execute(PROPOSE_PAIRS, &json!({"expected_revision":revision,"negative_suffix":".NEG"})).unwrap_err().code().as_str(),
        "invalid_params"
    );
    assert_eq!(session.execute(PROPOSE_PAIRS, &json!({"expected_revision":1.0})).unwrap_err().code().as_str(), "invalid_params");
    params["expected_revision"] = json!(revision + 1);
    assert_eq!(session.execute(PROPOSE_PAIRS, &params).unwrap_err(), CommandError::StaleRevision { current: revision });

    let command = crate::command(PROPOSE_PAIRS).unwrap().to_json();
    assert_eq!(command["params"]["dependentRequired"], json!({"positive_suffix":["negative_suffix"],"negative_suffix":["positive_suffix"]}));
    assert_eq!(command["params"]["properties"]["positive_suffix"]["maxLength"], json!(MAX_SUFFIX_CHARS));
    assert_eq!(command["params"]["properties"]["expected_revision"]["maximum"], json!(u64::MAX));
}

/// Incremental `PairProposalJob` honors zero and bounded step budgets and produces the exact
/// same proposal as synchronous `Session::execute`.
#[test]
fn pair_proposal_job_steps_incrementally_and_matches_execute() {
    let (mut session, _) = named_nets(&["CLK_P", "CLK_N", "D+", "D-", "MISS_P"]);
    let params = json!({"expected_revision":session.revision()});
    let expected = session.execute(PROPOSE_PAIRS, &params).unwrap()["pair_proposal"].clone();
    let mut job = session.prepare_pair_proposal(&params).unwrap();
    assert!(job.source().is_current(&session));
    assert!(!job.step(0));
    assert_eq!(job.work_done(), 0);
    let mut steps = 0;
    while !job.step(2) {
        steps += 1;
        assert!(steps < 500, "incremental proposal job did not converge");
    }
    assert!(steps > 1, "bounded budget should yield multiple slices");
    let actual = job.take_result().unwrap().unwrap();
    assert_eq!(serde_json::to_value(actual).unwrap(), expected);
}
