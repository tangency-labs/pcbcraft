//! Required test points per net: an opt-in, request-local check in `pcb.check_design`.
use super::*;
use crate::{
    ADD_VIA, SET_TEST_POINT, SET_VIA_PROTECTION,
    board::track::tests::{routed_fixture, view},
};

const KIND: &str = "test_point_coverage";

/// The first placed pad that belongs to a named net: its footprint ID, pad number, centre and net name.
fn netted_pad(session: &Session) -> (String, String, Point, String) {
    view(session)
        .footprints()
        .find_map(|footprint| {
            let id = footprint.id.clone();
            footprint.pads.into_iter().find_map(|pad| Some((id.clone(), pad.number, pad.center, pad.net?)))
        })
        .unwrap()
}

fn mark(session: &mut Session, target: Value, purpose: &str, sides: &str) {
    let board = session.project().unwrap().board_target().unwrap().board;
    session
        .apply(SET_TEST_POINT, &json!({"board":board,"target":target,"purpose":purpose,"sides":sides,"expected_revision":session.revision()}))
        .unwrap();
}

fn check(session: &Session, requirement: Value) -> Value {
    session.check_design(&json!({"test_points":requirement})).unwrap()
}

fn findings(report: &Value) -> Vec<Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == KIND).cloned().collect()
}

/// A net that requires 2 test points and has 1 marked pad is listed once as "1 of 2" with its
/// net, so locate can highlight it. At its count the net is not listed.
#[test]
fn a_net_below_its_required_count_is_listed_as_n_of_m() {
    let mut session = routed_fixture();
    let (footprint, pad, _, net) = netted_pad(&session);
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":pad}), "assembly", "top");

    let report = check(&session, json!({"purpose":"assembly","default":0,"nets":{net.clone():2}}));
    let listed = findings(&report);
    assert_eq!(listed.len(), 1, "{report:#}");
    assert!(listed[0]["message"].as_str().unwrap().contains("1 of 2"), "{:#}", listed[0]);
    assert_eq!(listed[0]["nets"][0]["name"], json!(net));
    assert_eq!(listed[0]["items"], json!([format!("{footprint}:{pad}")]), "only marked objects are listed: {:#}", listed[0]);
    assert_eq!(report["counts"][KIND], 1);
    assert_eq!(report["test_points"]["purpose"], "assembly");

    let met = check(&session, json!({"purpose":"assembly","default":0,"nets":{net:1}}));
    assert!(findings(&met).is_empty(), "{met:#}");
    assert!(met["counts"].get(KIND).is_none());
}

/// Without a requirement the check does not run: the report has no test-point findings or
/// echo, and is the same report as before this check existed.
#[test]
fn without_a_requirement_the_report_is_unchanged() {
    let session = routed_fixture();
    let report = session.check_design(&json!({})).unwrap();
    assert!(findings(&report).is_empty());
    assert!(report.get("test_points").is_none());
    assert!(report["counts"].get(KIND).is_none());
}

/// The default count applies to every net with pads; a net with no mark names that reason,
/// and a count of 0 exempts a net.
#[test]
fn the_default_count_applies_to_every_net_and_zero_exempts_one() {
    let session = routed_fixture();
    let (footprint, pad, _, net) = netted_pad(&session);
    let report = check(&session, json!({"purpose":"fabrication","default":1}));
    let listed = findings(&report);
    assert!(!listed.is_empty());
    let entry = listed.iter().find(|v| v["nets"][0]["name"] == json!(net)).unwrap();
    let message = entry["message"].as_str().unwrap();
    assert!(message.contains("0 of 1") && message.contains("no pad or via is marked for fabrication test"), "{message}");
    // With nothing marked, only the net's first pad is listed, so large nets keep small findings.
    assert_eq!(entry["items"], json!([format!("{footprint}:{pad}")]), "{entry:#}");

    let exempt = check(&session, json!({"purpose":"fabrication","default":1,"nets":{net.clone():0}}));
    assert!(findings(&exempt).iter().all(|v| v["nets"][0]["name"] != json!(net)));
    assert_eq!(findings(&exempt).len() + 1, listed.len());
}

/// A mark for the other purpose does not count, and a marked via counts only while its marked
/// face is open in the solder mask: tented, it is reported as covered.
#[test]
fn other_purpose_marks_do_not_count_and_a_tented_via_is_covered() {
    let mut session = routed_fixture();
    let (footprint, pad, at, net) = netted_pad(&session);
    mark(&mut session, json!({"kind":"pad","footprint":footprint,"pad":pad}), "assembly", "top");
    let other = check(&session, json!({"purpose":"fabrication","default":0,"nets":{net.clone():1}}));
    assert_eq!(findings(&other).len(), 1, "{other:#}");

    session.apply(ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()})).unwrap();
    let via = view(&session).vias()[0].id;
    session
        .apply(SET_VIA_PROTECTION, &json!({"board":session.project().unwrap().board_target().unwrap().board,"vias":[via],"protection":"open","expected_revision":session.revision()}))
        .unwrap();
    mark(&mut session, json!({"kind":"via","via":via}), "fabrication", "bottom");
    let open = check(&session, json!({"purpose":"fabrication","default":0,"nets":{net.clone():1}}));
    assert!(findings(&open).is_empty(), "{open:#}");

    session
        .apply(SET_VIA_PROTECTION, &json!({"board":session.project().unwrap().board_target().unwrap().board,"vias":[via],"protection":"tented","expected_revision":session.revision()}))
        .unwrap();
    let covered = check(&session, json!({"purpose":"fabrication","default":0,"nets":{net:1}}));
    let listed = findings(&covered);
    assert_eq!(listed.len(), 1, "{covered:#}");
    let message = listed[0]["message"].as_str().unwrap();
    assert!(message.contains("0 of 1") && message.contains("covered"), "{message}");
    assert!(listed[0]["items"].as_array().unwrap().contains(&json!(via.to_string())));
}

/// The background checker job reports the same findings as the synchronous check.
#[test]
fn the_checker_job_reports_the_same_test_point_findings() {
    let session = routed_fixture();
    let params = json!({"test_points":{"purpose":"assembly","default":1}});
    let expected = session.check_design(&params).unwrap();
    let mut job = session.design_check_job(&params).unwrap();
    while !job.step(3) {}
    assert_eq!(serde_json::to_value(job.take_report().unwrap()).unwrap(), expected);
    assert!(!findings(&expected).is_empty());
}

/// Malformed requirements and unknown net names are refused before checking.
#[test]
fn malformed_requirements_are_refused() {
    let session = routed_fixture();
    for requirement in [
        json!({"default":1}),
        json!({"purpose":"probe","default":1}),
        json!({"purpose":{"assembly":null},"default":1}),
        json!({"purpose":"assembly","default":-1}),
        json!({"purpose":"assembly","default":1,"nets":{"NO SUCH NET":1}}),
        json!({"purpose":"assembly","default":1,"extra":true}),
        json!(null),
    ] {
        let error = session.check_design(&json!({"test_points":requirement})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{requirement}: {error:?}");
    }
}
