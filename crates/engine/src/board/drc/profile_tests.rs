//! Rule-level findings for hard minimums that are looser than the fabrication profile a design
//! check is given: one finding per looser rule, never one per object.
use super::*;
use crate::{
    ADD_TRACKS, SET_RULES,
    board::{
        drc::tests::outline,
        rules::{BelowProfile, ComparedSource as Source},
        track::tests::{copper_layers, routed_fixture, view},
    },
};
use serde_json::json;

/// The identity of every profile document these tests give.
const PROFILE: Uuid = Uuid::from_u128(0x1282);

/// A complete profile document with these constraint groups, at revision 3.
fn document(constraints: Value) -> Value {
    json!({"format":crate::board::fabrication_profile::CURRENT_FORMAT,"id":PROFILE,"revision":3,"name":"Standard",
        "version_date":"2026-12-13","provenance":{"document":"Synthetic capability table"},"units":{"length":"nm","ratio":"1"},
        "constraints":constraints})
}

/// A profile that only sets the minimum copper spacing.
fn spacing_profile(min_copper_spacing_nm: i64) -> Value {
    document(json!({"copper":{"min_copper_spacing_nm":min_copper_spacing_nm}}))
}

/// Save board rules with this clearance and return the saved rule's UUID.
fn save_clearance(s: &mut Session, clearance_nm: i64) -> Uuid {
    let board = view(s).target.board;
    let rules = Rules { clearance_nm, ..Rules::default() };
    s.apply(SET_RULES, &json!({"board":board,"rules":rules,"expected_revision":s.revision()})).unwrap();
    view(s).authored_rules().unwrap().id
}

/// The fixture inside an outline, with a 0.28 mm track centred in the 0.45 mm gap between two
/// pads on different nets, so the track is 0.085 mm from each pad. Returns the track's UUID.
fn gap_board(s: &mut Session) -> String {
    outline(s);
    let f = view(s).footprints().find(|f| f.pads.iter().all(|p| p.net.is_some()) && f.pads[0].net != f.pads[1].net).unwrap();
    let (a, b) = (f.pads[0].center, f.pads[1].center);
    let x = (a.x_nm + b.x_nm) / 2;
    let points = json!([{"x_nm":x,"y_nm":a.y_nm-2_000_000},{"x_nm":x,"y_nm":a.y_nm+2_000_000}]);
    let existing: Vec<_> = view(s).tracks().iter().map(|track| track.id).collect();
    s.apply(ADD_TRACKS, &json!({"layer":copper_layers(s)[0],"width_nm":280_000,"points":points,"expected_revision":s.revision()})).unwrap();
    view(s).tracks().iter().map(|track| track.id).find(|id| !existing.contains(id)).unwrap().to_string()
}

/// The rule-level findings of a serialized report.
fn rule_findings(report: &Value) -> Vec<&Value> {
    report["violations"].as_array().unwrap().iter().filter(|violation| violation["kind"] == "rule_below_profile").collect()
}

/// Run the resumable checker on `params` to completion and return its report as JSON.
fn job_report(s: &Session, params: &Value) -> Value {
    let mut job = s.design_check_job(params).unwrap();
    while !job.step(4096) {}
    json!(job.take_report().unwrap())
}

/// The done test: a board rule of 0.08 mm under a 0.09 mm profile minimum gives one rule-level
/// finding with both values, while the objects it raised are still reported, each against the
/// profile value. The rule passes the 0.085 mm gaps on its own. The check edits nothing.
#[test]
fn a_looser_board_rule_gives_one_rule_level_finding_not_one_per_object() {
    let mut s = routed_fixture();
    let rule = save_clearance(&mut s, 80_000);
    let track = gap_board(&mut s);
    let board = view(&s).target.board;
    let history = (s.revision(), s.undo.len(), s.redo.len());
    let before = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();

    let baseline = s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap()["design_check"].clone();
    super::finding_tests::validate_report(&baseline);
    assert!(baseline["counts"].get("clearance").is_none(), "{baseline}");
    assert!(baseline["counts"].get("rule_below_profile").is_none(), "{baseline}");
    assert!(baseline.get("below_profile").is_none(), "{baseline}");

    let params = json!({"board":board,"fabrication_profile":spacing_profile(90_000)});
    let report = s.execute(CHECK_DESIGN, &params).unwrap()["design_check"].clone();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["counts"]["clearance"], 2, "{report}");
    let gaps: Vec<_> = report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == "clearance").collect();
    assert!(gaps.iter().all(|gap| gap["items"].as_array().unwrap().contains(&json!(track))), "{gaps:?}");
    assert!(gaps.iter().all(|gap| gap["message"].as_str().unwrap().contains("below the 0.090 mm rule")), "{gaps:?}");

    assert_eq!(report["counts"]["rule_below_profile"], 1, "{report}");
    assert_eq!(report["total"], baseline["total"].as_u64().unwrap() + 3);
    let found = rule_findings(&report);
    assert_eq!(found.len(), 1);
    assert_eq!(
        *found[0],
        json!({"kind":"rule_below_profile",
            "message":"Board rule 0.080 mm for copper clearance is below the profile minimum 0.090 mm (copper.min_copper_spacing_nm)",
            "at":{"x_nm":0,"y_nm":0},"items":[],"rule_id":"fabrication_profile_minimum","rule_source":"implicit"})
    );
    assert_eq!(
        report["below_profile"],
        json!([{"field":"clearance_nm","rule_nm":80_000,"rule_source":{"kind":"board","rule":rule},"profile_nm":90_000,
            "profile":PROFILE,"revision":3,"entry":"copper.min_copper_spacing_nm"}])
    );
    assert_eq!(report["rules"]["clearance_nm"], 90_000);
    assert_eq!(
        report["sources"]["clearance_nm"],
        json!({"kind":"fabrication_profile","profile":PROFILE,"revision":3,"entry":"copper.min_copper_spacing_nm"})
    );

    assert_eq!(job_report(&s, &params), report);
    assert_eq!(s.check_design(&params).unwrap(), report);
    assert_eq!((s.revision(), s.undo.len(), s.redo.len()), history);
    assert_eq!(crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap(), before);
    assert_eq!(s.execute(CHECK_DESIGN, &json!({"board":board})).unwrap()["design_check"], baseline);
}

/// Issue 1282's acceptance case: a 0.1 mm board clearance under a 0.15 mm profile minimum is one
/// report line that gives both values, and works with review filters (v2 report schema).
#[test]
fn a_board_clearance_of_0_1_mm_under_a_0_15_mm_profile_is_one_line_with_both_values() {
    let mut s = routed_fixture();
    outline(&mut s);
    save_clearance(&mut s, 100_000);
    let board = view(&s).target.board;
    let profile = spacing_profile(150_000);
    let report = s.check_design(&json!({"board":board,"fabrication_profile":profile})).unwrap();
    super::finding_tests::validate_report(&report);
    let found = rule_findings(&report);
    assert_eq!(found.len(), 1, "{report}");
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.contains("0.100 mm") && message.contains("0.150 mm"), "{message}");
    assert_eq!(report["counts"]["rule_below_profile"], 1);

    let filtered =
        s.check_design(&json!({"board":board,"fabrication_profile":profile,"kinds":["rule_below_profile"],"severities":["error"]})).unwrap();
    super::finding_tests::validate_report(&filtered);
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["counts"]["rule_below_profile"], 1);
    assert_eq!(filtered["overall"]["counts"]["rule_below_profile"], 1);
    assert_eq!(filtered["below_profile"], report["below_profile"]);

    let warnings_only =
        s.check_design(&json!({"board":board,"fabrication_profile":profile,"kinds":["rule_below_profile"],"severities":["warning"]})).unwrap();
    super::finding_tests::validate_report(&warnings_only);
    assert_eq!(warnings_only["total"], 0);
    assert_eq!(warnings_only["overall"]["counts"]["rule_below_profile"], 1);
}

/// A profile minimum equal to or looser than the rule raises nothing, so the report is exactly
/// the report without a profile: no rule-level finding, no `below_profile` and the same sources.
#[test]
fn an_equal_or_looser_profile_minimum_gives_no_rule_finding() {
    let mut s = routed_fixture();
    outline(&mut s);
    save_clearance(&mut s, 100_000);
    let board = view(&s).target.board;
    let baseline = s.check_design(&json!({"board":board})).unwrap();
    for minimum in [100_000, 90_000] {
        let params = json!({"board":board,"fabrication_profile":spacing_profile(minimum)});
        let report = s.check_design(&params).unwrap();
        assert_eq!(report, baseline, "profile minimum {minimum}");
        assert!(rule_findings(&report).is_empty());
        assert!(report.get("below_profile").is_none());
        assert_eq!(job_report(&s, &params), baseline, "profile minimum {minimum}");
    }
    assert!(json!(view(&s).effective_rules()).get("below_profile").is_none());
}

/// Every minimum the profile raises gives its own finding, in comparison order, and each names
/// where the looser value came from: the request or the built-in defaults of a board without
/// saved rules.
#[test]
fn each_raised_minimum_is_reported_once_with_the_source_of_its_rule() {
    let mut s = routed_fixture();
    outline(&mut s);
    assert!(view(&s).authored_rules().is_none());
    let board = view(&s).target.board;
    let builtin = Rules::default();
    let profile = document(json!({
        "copper":{"min_copper_spacing_nm":150_000,"min_trace_width_nm":180_000,"copper_to_edge_clearance_nm":400_000},
        "holes":{"min_via_land_diameter_nm":600_000,"min_annular_ring_nm":120_000}}));
    let params = json!({"board":board,"clearance_nm":100_000,"fabrication_profile":profile});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["counts"]["rule_below_profile"], 5, "{report}");

    let expected = [
        ("clearance_nm", 100_000, Source::Request, 150_000, capability::Limit::CopperSpacing),
        ("min_track_width_nm", builtin.min_track_width_nm, Source::Builtin, 180_000, capability::Limit::TraceWidth),
        ("edge_clearance_nm", builtin.edge_clearance_nm, Source::Builtin, 400_000, capability::Limit::CopperToEdge),
        ("min_via_diameter_nm", builtin.min_via_diameter_nm, Source::Builtin, 600_000, capability::Limit::ViaLand),
        ("min_annular_ring_nm", builtin.min_annular_ring_nm, Source::Builtin, 120_000, capability::Limit::AnnularRing),
    ]
    .map(|(field, rule_nm, rule_source, profile_nm, limit)| BelowProfile {
        field: field.into(),
        rule_nm,
        rule_source,
        profile_nm,
        profile: PROFILE,
        revision: 3,
        entry: limit,
    });
    assert_eq!(report["below_profile"], json!(expected));
    for below in &expected {
        assert_eq!(report["sources"][&below.field]["kind"], "fabrication_profile");
    }
    let messages: Vec<_> = rule_findings(&report).into_iter().map(|finding| finding["message"].as_str().unwrap()).collect();
    assert_eq!(
        messages,
        [
            "Requested rule 0.100 mm for copper clearance is below the profile minimum 0.150 mm (copper.min_copper_spacing_nm)",
            "Built-in rule 0.150 mm for minimum track width is below the profile minimum 0.180 mm (copper.min_trace_width_nm)",
            "Built-in rule 0.300 mm for copper to board edge is below the profile minimum 0.400 mm (copper.copper_to_edge_clearance_nm)",
            "Built-in rule 0.050001 mm for minimum via diameter is below the profile minimum 0.600 mm (holes.min_via_land_diameter_nm)",
            "Built-in rule 0.100 mm for minimum annular ring is below the profile minimum 0.120 mm (holes.min_annular_ring_nm)",
        ]
    );
    assert_eq!(job_report(&s, &params), report);
}

#[test]
fn profile_messages_preserve_nanometres_in_both_values() {
    let mut s = routed_fixture();
    for (saved, limit, a, b) in [(200_000, 200_001, "0.200", "0.200001"), (123_450, 123_500, "0.12345", "0.1235")] {
        save_clearance(&mut s, saved);
        let params = json!({"fabrication_profile":spacing_profile(limit)});
        let report = s.check_design(&params).unwrap();
        let findings = rule_findings(&report);
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0]["message"],
            format!("Board rule {a} mm for copper clearance is below the profile minimum {b} mm (copper.min_copper_spacing_nm)")
        );
        assert_eq!(job_report(&s, &params), report);
    }
}

/// Neither a winning request nor a winning profile changes the comparison with the saved rule.
#[test]
fn diagnostic_overrides_keep_the_saved_clearance_and_rule_id() {
    let mut s = routed_fixture();
    let rule = save_clearance(&mut s, 100_000);
    for (requested, winner) in [(120_000, "fabrication_profile"), (150_000, "request"), (200_000, "request")] {
        let params = json!({"clearance_nm":requested,"fabrication_profile":spacing_profile(150_000)});
        let report = s.check_design(&params).unwrap();
        assert_eq!(report["rules"]["clearance_nm"], requested.max(150_000));
        assert_eq!(report["sources"]["clearance_nm"]["kind"], winner);
        assert_eq!(
            report["below_profile"],
            json!([{"field":"clearance_nm","rule_nm":100_000,"rule_source":{"kind":"board","rule":rule},
                "profile_nm":150_000,"profile":PROFILE,"revision":3,"entry":"copper.min_copper_spacing_nm"}])
        );
        let rows = rule_findings(&report);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["message"],
            "Board rule 0.100 mm for copper clearance is below the profile minimum 0.150 mm (copper.min_copper_spacing_nm)"
        );
        assert_eq!(job_report(&s, &params), report);
    }
}

/// Exercise the maximum report on an empty board. The extra comparisons do not set floors.
#[test]
fn twelve_looser_board_minimums_are_distinct_even_without_objects() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    outline(&mut s);
    let board = view(&s).target.board;
    let rules = Rules {
        clearance_nm: 100_000,
        min_via_drill_nm: 100_000,
        min_plated_drill_nm: 100_000,
        min_plated_slot_width_nm: 100_000,
        min_non_plated_drill_nm: 100_000,
        min_non_plated_slot_width_nm: 100_000,
        ..Rules::default()
    };
    let mut save = crate::board::rules::set_rules_params(board, s.revision(), Some(rules));
    save["hole_spacing"] = json!({"hole_to_hole_nm":100_000});
    s.apply(SET_RULES, &save).unwrap();
    let id = view(&s).authored_rules().unwrap().id;
    let settings = json!({"text_height_nm":1_000_000,"stroke_width_nm":150_000,"pad_clearance_nm":100_000});
    s.apply(crate::SET_SILKSCREEN, &json!({"settings":settings,"expected_revision":s.revision()})).unwrap();
    let profile = document(json!({
        "copper":{"min_copper_spacing_nm":150_000,"min_trace_width_nm":180_000,"copper_to_edge_clearance_nm":400_000},
        "holes":{"min_via_land_diameter_nm":600_000,"min_annular_ring_nm":120_000,"min_finished_plated_hole_nm":160_000,
            "min_finished_unplated_hole_nm":170_000,"min_hole_to_hole_clearance_nm":150_000},
        "silkscreen":{"min_pad_or_mask_clearance_nm":180_000}}));
    let mut params = json!({"board":board,"fabrication_profile":profile,"hole_to_hole_nm":200_000,"min_via_drill_nm":180_000});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["total"], 12, "{report}");
    assert_eq!(report["counts"]["rule_below_profile"], 12);
    let rows = report["below_profile"].as_array().unwrap();
    assert_eq!(rows.len(), 12);
    let messages: BTreeSet<_> = rule_findings(&report).iter().map(|r| r["message"].as_str().unwrap()).collect();
    assert_eq!(messages.len(), 12);
    for (field, minimum, entry) in [
        ("min_via_drill_nm", 160_000, "holes.min_finished_plated_hole_nm"),
        ("min_plated_drill_nm", 160_000, "holes.min_finished_plated_hole_nm"),
        ("min_plated_slot_width_nm", 160_000, "holes.min_finished_plated_hole_nm"),
        ("min_non_plated_drill_nm", 170_000, "holes.min_finished_unplated_hole_nm"),
        ("min_non_plated_slot_width_nm", 170_000, "holes.min_finished_unplated_hole_nm"),
        ("hole_to_hole_nm", 150_000, "holes.min_hole_to_hole_clearance_nm"),
        ("pad_clearance_nm", 180_000, "silkscreen.min_pad_or_mask_clearance_nm"),
    ] {
        let source = if field == "pad_clearance_nm" { json!({"kind":"silkscreen"}) } else { json!({"kind":"board","rule":id}) };
        assert!(
            rows.contains(&json!({"field":field,"rule_nm":100_000,"rule_source":source,"profile_nm":minimum,
            "profile":PROFILE,"revision":3,"entry":entry})),
            "{field}: {rows:?}"
        );
        assert_ne!(report["sources"][field]["kind"], "fabrication_profile");
    }
    assert_eq!(report["hole_spacing"]["hole_to_hole_nm"], 200_000);
    assert_eq!(report["rules"]["min_via_drill_nm"], 180_000);
    assert_eq!(report["rules"]["min_plated_slot_width_nm"], 100_000);
    assert_eq!(job_report(&s, &params), report);
    params["kinds"] = json!(["rule_below_profile"]);
    let filtered = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&filtered);
    assert_eq!(filtered["below_profile"], report["below_profile"]);
    assert_eq!(filtered["violations"], report["violations"]);
}

#[test]
fn omitted_spacing_disabled_hole_bounds_and_plated_tool_limits_do_not_create_comparisons() {
    let mut s = routed_fixture();
    save_clearance(&mut s, 100_000);
    let baseline = s.check_design(&json!({})).unwrap();
    let profile = document(json!({"holes":{"min_hole_to_hole_clearance_nm":150_000,"min_finished_plated_hole_nm":50_000,
        "min_finished_unplated_hole_nm":150_000,"min_tool_drill_plated_nm":200_000,"min_tool_drill_unplated_nm":200_000}}));
    let params = json!({"fabrication_profile":profile});
    assert_eq!(s.check_design(&params).unwrap(), baseline);
    assert_eq!(job_report(&s, &params), baseline);

    let board = view(&s).target.board;
    let rules = Rules { min_plated_drill_nm: 100_000, min_plated_slot_width_nm: 100_000, ..Rules::default() };
    let mut save = crate::board::rules::set_rules_params(board, s.revision(), Some(rules));
    save["hole_spacing"] = json!({"hole_to_hole_nm":0});
    s.apply(SET_RULES, &save).unwrap();
    let profile =
        document(json!({"holes":{"min_hole_to_hole_clearance_nm":150_000,"min_tool_drill_plated_nm":200_000,"min_tool_drill_unplated_nm":200_000}}));
    let params = json!({"fabrication_profile":profile});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["below_profile"].as_array().unwrap().len(), 1);
    assert_eq!(report["below_profile"][0]["field"], "hole_to_hole_nm");
    assert_eq!(report["below_profile"][0]["rule_nm"], 0);
    assert_eq!(job_report(&s, &params), report);
}

#[test]
fn non_plated_hole_and_slot_rules_use_the_stricter_unplated_profile_bound() {
    let mut s = routed_fixture();
    outline(&mut s);
    let board = view(&s).target.board;
    let rules = Rules {
        min_plated_drill_nm: 100_000,
        min_plated_slot_width_nm: 100_000,
        min_non_plated_drill_nm: 100_000,
        min_non_plated_slot_width_nm: 120_000,
        ..Rules::default()
    };
    let save = crate::board::rules::set_rules_params(board, s.revision(), Some(rules));
    s.apply(SET_RULES, &save).unwrap();
    let id = view(&s).authored_rules().unwrap().id;

    // Tool-only unplated minimum applies to both enabled non-plated rules; plated tool stays excluded.
    let tool_only = document(json!({"holes":{"min_tool_drill_plated_nm":200_000,"min_tool_drill_unplated_nm":200_000}}));
    let params = json!({"board":board,"fabrication_profile":tool_only});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["counts"]["rule_below_profile"], 2, "{report}");
    assert_eq!(
        report["below_profile"],
        json!([
            {"field":"min_non_plated_drill_nm","rule_nm":100_000,"rule_source":{"kind":"board","rule":id},"profile_nm":200_000,
                "profile":PROFILE,"revision":3,"entry":"holes.min_tool_drill_unplated_nm"},
            {"field":"min_non_plated_slot_width_nm","rule_nm":120_000,"rule_source":{"kind":"board","rule":id},"profile_nm":200_000,
                "profile":PROFILE,"revision":3,"entry":"holes.min_tool_drill_unplated_nm"},
        ])
    );
    let messages: Vec<_> = rule_findings(&report).into_iter().map(|finding| finding["message"].as_str().unwrap()).collect();
    assert_eq!(
        messages,
        [
            "Board rule 0.100 mm for minimum non-plated drill is below the profile minimum 0.200 mm (holes.min_tool_drill_unplated_nm)",
            "Board rule 0.120 mm for minimum non-plated slot width is below the profile minimum 0.200 mm (holes.min_tool_drill_unplated_nm)",
        ]
    );
    assert_eq!(report["rules"]["min_non_plated_drill_nm"], 100_000);
    assert_eq!(report["rules"]["min_non_plated_slot_width_nm"], 120_000);
    assert_ne!(report["sources"]["min_non_plated_drill_nm"]["kind"], "fabrication_profile");
    assert_ne!(report["sources"]["min_non_plated_slot_width_nm"]["kind"], "fabrication_profile");
    assert_eq!(job_report(&s, &params), report);

    let filtered = s.check_design(&json!({"board":board,"fabrication_profile":tool_only,"kinds":["rule_below_profile"]})).unwrap();
    super::finding_tests::validate_report(&filtered);
    assert_eq!(filtered["below_profile"], report["below_profile"]);

    // Both unplated bounds present with tool stricter: one row per field citing the stricter tool entry.
    let stricter_tool = document(json!({"holes":{"min_finished_unplated_hole_nm":110_000,"min_tool_drill_unplated_nm":200_000}}));
    let params = json!({"board":board,"fabrication_profile":stricter_tool});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["counts"]["rule_below_profile"], 2, "{report}");
    assert_eq!(report["below_profile"][0]["entry"], "holes.min_tool_drill_unplated_nm");
    assert_eq!(report["below_profile"][0]["profile_nm"], 200_000);
    assert_eq!(report["below_profile"][1]["entry"], "holes.min_tool_drill_unplated_nm");
    assert_eq!(report["below_profile"][1]["profile_nm"], 200_000);
    assert_eq!(job_report(&s, &params), report);

    // Equal finished and tool bounds resolve deterministically to the finished-hole entry.
    let equal_bounds = document(json!({"holes":{"min_finished_unplated_hole_nm":150_000,"min_tool_drill_unplated_nm":150_000}}));
    let params = json!({"board":board,"fabrication_profile":equal_bounds});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["counts"]["rule_below_profile"], 2, "{report}");
    assert_eq!(report["below_profile"][0]["entry"], "holes.min_finished_unplated_hole_nm");
    assert_eq!(report["below_profile"][0]["profile_nm"], 150_000);
    assert_eq!(report["below_profile"][1]["entry"], "holes.min_finished_unplated_hole_nm");
    assert_eq!(report["below_profile"][1]["profile_nm"], 150_000);
    assert_eq!(job_report(&s, &params), report);

    // A tool bound equal to one rule reports only the strictly looser rule.
    let partial = document(json!({"holes":{"min_tool_drill_unplated_nm":120_000}}));
    let params = json!({"board":board,"fabrication_profile":partial});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["below_profile"].as_array().unwrap().len(), 1);
    assert_eq!(report["below_profile"][0]["field"], "min_non_plated_drill_nm");
    assert_eq!(report["below_profile"][0]["entry"], "holes.min_tool_drill_unplated_nm");
    assert_eq!(job_report(&s, &params), report);

    // Disabling one non-plated rule skips it while keeping the enabled one compared.
    let partial_rules = Rules { min_non_plated_drill_nm: 100_000, min_non_plated_slot_width_nm: 0, ..Rules::default() };
    let save = crate::board::rules::set_rules_params(board, s.revision(), Some(partial_rules));
    s.apply(SET_RULES, &save).unwrap();
    let params = json!({"board":board,"fabrication_profile":tool_only});
    let report = s.check_design(&params).unwrap();
    super::finding_tests::validate_report(&report);
    assert_eq!(report["below_profile"].as_array().unwrap().len(), 1);
    assert_eq!(report["below_profile"][0]["field"], "min_non_plated_drill_nm");
    assert_eq!(report["below_profile"][0]["entry"], "holes.min_tool_drill_unplated_nm");
    assert_eq!(job_report(&s, &params), report);
}

/// The finding is built from the recorded rule alone: a board rule is labelled as such, and the
/// finding has no place, names no object and cannot be waived.
#[test]
fn a_rule_finding_names_no_object_and_has_no_place() {
    let below = BelowProfile {
        field: "edge_clearance_nm".into(),
        rule_nm: 250_000,
        rule_source: Source::Board { rule: Uuid::from_u128(5) },
        profile_nm: 300_000,
        profile: PROFILE,
        revision: 1,
        entry: capability::Limit::CopperToEdge,
    };
    let finding = below_profile_finding(&below);
    assert_eq!(finding.kind, Kind::RuleBelowProfile);
    assert_eq!(
        finding.message,
        "Board rule 0.250 mm for copper to board edge is below the profile minimum 0.300 mm (copper.copper_to_edge_clearance_nm)"
    );
    assert_eq!(finding.at, Point { x_nm: 0, y_nm: 0 });
    assert!(finding.items.is_empty() && finding.nets.is_empty());
    assert!(!finding.can_be_waived());
    assert_eq!(finding.kind.severity(), Severity::Error);
    assert_eq!(json!(Kind::RuleBelowProfile), json!("rule_below_profile"));
}
