//! Optional minimum solder mask sliver (#1217): strips between same-face openings, overlap and
//! touch exclusions, separate faces, parity with the resumable job and the mask Gerber, and
//! unchanged reports and bytes while unset. Silkscreen clearance measures the same openings,
//! open via faces included (#1219).
use super::*;
use crate::board::{rules::Values, track::tests::view};
use crate::persistence::{decode_documents, encode_documents};
use crate::{ADD_DRAWING, ADD_VIA, INITIALIZE_BOARD_SETUP, SET_RULES, SET_VIA_PROTECTION, kicad_import};
use serde_json::json;

const MM: i64 = 1_000_000;

/// Real sliver and legend violations for the report schema inventory.
pub(super) fn report_board() -> Session {
    let mut s = two_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 650_000, 10 * MM);
    open_vias(&mut s);
    legend_beside_via(&mut s, crate::board::setup::Side::Front);
    s
}

/// A two-layer board with a closed outline and no footprints.
fn two_layers() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    super::tests::outline(&mut s);
    s
}

/// Add a 0.6 mm via with a 0.3 mm drill and return its UUID.
fn via(s: &mut Session, x_nm: i64, y_nm: i64) -> String {
    s.apply(ADD_VIA, &json!({"at":{"x_nm":x_nm,"y_nm":y_nm},"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    view(s).vias().iter().find(|via| via.at == Point { x_nm, y_nm }).unwrap().id.to_string()
}

/// Leave both mask faces open over every via without its own protection.
fn open_vias(s: &mut Session) {
    let board = view(s).target.board;
    s.apply(SET_VIA_PROTECTION, &json!({"board":board,"board_default":true,"protection":"open","expected_revision":s.revision()})).unwrap();
}

/// Give the addressed vias their own protection.
fn protect(s: &mut Session, vias: &[&str], protection: &str) {
    let board = view(s).target.board;
    s.apply(SET_VIA_PROTECTION, &json!({"board":board,"vias":vias,"protection":protection,"expected_revision":s.revision()})).unwrap();
}

/// Findings of one kind from a serialized report.
fn findings<'a>(report: &'a serde_json::Value, kind: &str) -> Vec<&'a serde_json::Value> {
    report["violations"].as_array().unwrap().iter().filter(|v| v["kind"] == kind).collect()
}

/// Save complete board defaults, and solder mask rules when given, through the shared command.
fn set_rules(s: &mut Session, rules: serde_json::Value, mask: Option<serde_json::Value>) -> Result<u64, CommandError> {
    let board = s.project().unwrap().board_target().unwrap().board;
    let mut params = json!({"board":board,"expected_revision":s.revision(),"rules":rules});
    if let Some(mask) = mask {
        params["solder_mask"] = mask;
    }
    s.apply(SET_RULES, &params)
}

/// The resumable job gives the synchronous report for every batch size.
fn assert_job_matches(s: &Session, params: &serde_json::Value) {
    let expected = s.check_design(params).unwrap();
    for budget in [1, 7, 4096] {
        let mut job = s.design_check_job(params).unwrap();
        let mut steps = 0;
        while !job.step(budget) {
            steps += 1;
            assert!(steps < 100_000);
        }
        assert_eq!(json!(job.take_report().unwrap()), expected, "budget={budget}");
    }
}

/// Two open 0.6 mm vias 0.65 mm apart leave a 0.05 mm strip of mask on each face: a 0.1 mm
/// rule reports one finding per face, naming both vias, with the measured width and the
/// middle of the strip. The exact limit passes, and tented vias plot no opening.
#[test]
fn open_vias_closer_than_the_rule_are_flagged_on_each_open_face() {
    let mut s = two_layers();
    let a = via(&mut s, 10 * MM, 10 * MM);
    let b = via(&mut s, 10 * MM + 650_000, 10 * MM);
    let rule = json!({"min_mask_sliver_nm":100_000});
    assert!(findings(&s.check_design(&rule).unwrap(), "mask_sliver").is_empty(), "unprotected vias are covered by mask");

    open_vias(&mut s);
    let report = s.check_design(&rule).unwrap();
    let found = findings(&report, "mask_sliver");
    assert_eq!(found.len(), 2, "{report:#}");
    let mut items = vec![a.clone(), b.clone()];
    items.sort();
    let messages: Vec<_> = found.iter().map(|finding| finding["message"].as_str().unwrap()).collect();
    assert!(messages.contains(&"Front solder mask sliver 0.050 mm is below the 0.100 mm rule"), "{messages:?}");
    assert!(messages.contains(&"Back solder mask sliver 0.050 mm is below the 0.100 mm rule"), "{messages:?}");
    for finding in &found {
        assert_eq!(finding["items"], json!(items));
        assert_eq!(finding["at"], json!({"x_nm":10 * MM + 325_000,"y_nm":10 * MM}));
    }
    assert_eq!(report["solder_mask"], rule);
    assert_eq!(report["sources"]["min_mask_sliver_nm"]["kind"], "request");
    assert!(findings(&s.check_design(&json!({"min_mask_sliver_nm":50_000})).unwrap(), "mask_sliver").is_empty(), "equality passes");

    let unset = s.check_design(&json!({})).unwrap();
    assert!(findings(&unset, "mask_sliver").is_empty() && findings(&unset, "mask_sliver_unavailable").is_empty());
    assert!(unset.get("solder_mask").is_none() && unset["sources"].get("min_mask_sliver_nm").is_none());

    protect(&mut s, &[&a], "tented");
    assert!(findings(&s.check_design(&rule).unwrap(), "mask_sliver").is_empty(), "a tented via plots no opening");
}

/// An opening on the front face is never paired with one on the back, however close.
#[test]
fn openings_on_different_faces_are_not_paired() {
    let mut s = two_layers();
    let a = via(&mut s, 10 * MM, 10 * MM);
    let b = via(&mut s, 10 * MM + 650_000, 10 * MM);
    protect(&mut s, &[&a], "tented_top");
    protect(&mut s, &[&b], "tented_bottom");
    let report = s.check_design(&json!({"min_mask_sliver_nm":100_000})).unwrap();
    assert!(findings(&report, "mask_sliver").is_empty(), "{report:#}");
}

/// Openings that overlap or touch are one opening, and a strip whose middle another opening
/// covers is open there, so none of them is a sliver.
#[test]
fn overlapping_touching_and_covered_openings_are_not_slivers() {
    let mut s = two_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 500_000, 10 * MM);
    via(&mut s, 10 * MM, 12 * MM);
    via(&mut s, 10 * MM + 600_000, 12 * MM);
    via(&mut s, 10 * MM, 14 * MM);
    via(&mut s, 10 * MM + 650_000, 14 * MM);
    via(&mut s, 10 * MM + 325_000, 14 * MM);
    open_vias(&mut s);
    let report = s.check_design(&json!({"min_mask_sliver_nm":100_000})).unwrap();
    assert!(findings(&report, "mask_sliver").is_empty(), "{report:#}");
}

/// The resumable job gives the synchronous report for every batch size, with saved and
/// request-local mask rules.
#[test]
fn resumable_mask_findings_match_the_synchronous_check() {
    let mut s = two_layers();
    for column in 0..4 {
        via(&mut s, 10 * MM + column * 650_000, 10 * MM);
    }
    open_vias(&mut s);
    let board = view(&s).target.board;
    set_rules(&mut s, json!(Values::default()), Some(json!({"min_mask_sliver_nm":60_000}))).unwrap();
    for params in [json!({"board":board}), json!({"board":board,"min_mask_sliver_nm":100_000})] {
        assert_eq!(findings(&s.check_design(&params).unwrap(), "mask_sliver").len(), 6, "three gaps on each face");
        assert_job_matches(&s, &params);
    }
}

/// Fine-pitch pads whose mask expansion leaves a 0.05 mm dam are reported at a 0.1 mm rule,
/// naming both pads; pads whose expanded openings overlap are ganged and pass. The same
/// openings are flashed into the top mask Gerber.
#[test]
fn fine_pitch_pad_expansion_leaves_a_flagged_dam() {
    let schematic = r#"(kicad_sch (version 20231120)
      (lib_symbols (symbol "Test:R" (property "Reference" "R") (property "Value" "R")
        (symbol "R_1_1" (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
      (symbol (lib_id "Test:R") (at 20 20 0) (unit 1) (property "Reference" "R1")))"#;
    let board = r#"(kicad_pcb (version 20260206)
      (gr_rect (start 0 0) (end 25 25) (layer "Edge.Cuts"))
      (footprint "Test:Fine" (at 10 10) (layer "F.Cu") (attr board_only) (property "Reference" "U1")
        (pad "1" smd rect (at 0 0) (size 0.3 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.075))
        (pad "2" smd rect (at 0.5 0) (size 0.3 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.075))
        (pad "3" smd rect (at 2 0) (size 0.3 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.15))
        (pad "4" smd rect (at 2.5 0) (size 0.3 1) (layers "F.Cu" "F.Mask") (solder_mask_margin 0.15))))"#;
    let imported = kicad_import::board::import(kicad_import::import(schematic, "Mask sliver").unwrap(), board).unwrap();
    let mut s = Session::default();
    s.open_snapshot(imported.project);
    let board = s.project().unwrap().boards().next().unwrap();
    let mask = board.fabrication_outputs().unwrap().into_iter().find(|file| file.name.ends_with("-Mask_Top.gbr")).unwrap().contents;
    assert_eq!(mask.matches("D03*").count(), 4, "each pad opening is flashed");

    let params = json!({"min_mask_sliver_nm":100_000});
    let report = s.check_design(&params).unwrap();
    let found = findings(&report, "mask_sliver");
    assert_eq!(found.len(), 1, "{report:#}");
    assert_eq!(found[0]["message"], "Front solder mask sliver 0.050 mm is below the 0.100 mm rule");
    assert_eq!(found[0]["at"]["x_nm"], 10_250_000);
    let items: Vec<_> = found[0]["items"].as_array().unwrap().iter().map(|item| item.as_str().unwrap()).collect();
    assert!(items.len() == 2 && items[0].ends_with(":1") && items[1].ends_with(":2"), "{items:?}");
    assert!(findings(&report, "mask_sliver_unavailable").is_empty());
    assert!(findings(&s.check_design(&json!({})).unwrap(), "mask_sliver").is_empty(), "unset rule checks nothing");
    assert_job_matches(&s, &params);
}

/// Over the shared command path, `pcb.check_design` takes the request-local minimum and
/// reports the finding kind, its count and the rule's source inside its `design_check`
/// envelope.
#[test]
fn check_design_command_reports_mask_slivers() {
    let mut s = two_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 650_000, 10 * MM);
    open_vias(&mut s);
    let board = view(&s).target.board;
    let reply = s.execute(CHECK_DESIGN, &json!({"board":board,"min_mask_sliver_nm":100_000})).unwrap();
    let report = &reply["design_check"];
    assert_eq!(report["counts"]["mask_sliver"], 2, "{reply:#}");
    assert_eq!(report["solder_mask"], json!({"min_mask_sliver_nm":100_000}));
    assert_eq!(report["sources"]["min_mask_sliver_nm"], json!({"kind":"request"}));
    assert!(s.execute(CHECK_DESIGN, &json!({"board":board,"min_mask_sliver_nm":-1})).is_err());
}

/// Unset rules keep saved bytes. Setting the rule saves a `solder_mask` object under board format
/// 88, which older builds report as newer. It round-trips and applies with a board source; a
/// request cannot weaken it, a rules edit without `solder_mask` keeps it, and clearing it restores the earlier bytes. Malformed
/// saved records are refused on load.
#[test]
fn saved_mask_rule_round_trips_and_unset_keeps_bytes() {
    let mut s = two_layers();
    via(&mut s, 10 * MM, 10 * MM);
    via(&mut s, 10 * MM + 650_000, 10 * MM);
    open_vias(&mut s);
    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&plain);
    assert!(!String::from_utf8_lossy(&plain[&path]).contains("\"solder_mask\""));
    let revision = s.revision();
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(s.revision(), revision, "empty mask rules on a board without them are no change");

    set_rules(&mut s, json!(Values::default()), Some(json!({"min_mask_sliver_nm":100_000}))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let authored = "\"solder_mask\":{\"min_mask_sliver_nm\":100000}";
    assert!(String::from_utf8_lossy(&saved[&path]).contains(authored));
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let effective = reopened.board_view(reopened.board_target().unwrap()).unwrap().effective_rules();
    assert_eq!(effective.solder_mask.min_mask_sliver_nm, Some(100_000));
    assert!(matches!(effective.sources["min_mask_sliver_nm"], crate::board::rules::Source::Board { .. }));
    assert_eq!(findings(&s.check_design(&json!({})).unwrap(), "mask_sliver").len(), 2, "saved rule applies");
    assert!(s.check_design(&json!({"min_mask_sliver_nm":50_000})).is_err(), "a request cannot weaken a saved minimum");

    set_rules(&mut s, json!(Values { clearance_nm: 250_000, ..Values::default() }), None).unwrap();
    assert_eq!(view(&s).effective_rules().solder_mask.min_mask_sliver_nm, Some(100_000), "omitted mask rules are kept");
    for array in [json!([]), json!([100_000])] {
        assert!(set_rules(&mut s, json!(Values::default()), Some(array)).is_err(), "an array cannot clear or set mask rules");
    }
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);
    for bad in [json!({"min_mask_sliver_nm":-1}), json!({"min_mask_sliver_nm":null}), json!({"other_nm":1})] {
        assert!(set_rules(&mut s, json!(Values::default()), Some(bad)).is_err());
    }
    assert!(set_rules(&mut s, json!(null), Some(json!({"min_mask_sliver_nm":1}))).is_err(), "mask rules need board defaults");
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), plain);

    let text = String::from_utf8(saved[&path].clone()).unwrap();
    let plain_text = String::from_utf8(plain[&path].clone()).unwrap();
    let header = "\"format\": \"pcbcraft-board/88\"";
    assert!(text.contains(header) && !plain_text.contains(header));
    let mut relabelled = saved.clone();
    relabelled.insert(path.clone(), text.replacen(header, "\"format\": \"pcbcraft-board/87\"", 1).into_bytes());
    assert!(decode_documents(&relabelled).unwrap_err().contains("solder mask rules require board format pcbcraft-board/88"));
    let start = plain_text.find("pcbcraft-board/").unwrap();
    let end = start + plain_text[start..].find('"').unwrap();
    relabelled.insert(path.clone(), format!("{}pcbcraft-board/88{}", &plain_text[..start], &plain_text[end..]).into_bytes());
    assert!(decode_documents(&relabelled).unwrap_err().contains("pcbcraft-board/88 requires one"));
    for mask in ["\"solder_mask\":{}", "\"solder_mask\":null", "\"solder_mask\":{\"min_mask_sliver_nm\":-5}"] {
        let mut documents = saved.clone();
        documents.insert(path.clone(), text.replace(authored, mask).into_bytes());
        assert!(decode_documents(&documents).is_err(), "{mask}");
    }
}

/// Draw a short 0.1 mm legend stroke on one face, 0.4 mm right of the via at 10 mm, 10 mm,
/// and return the drawing ID. Its edge is 0.05 mm from a 0.6 mm via opening.
fn legend_beside_via(s: &mut Session, side: crate::board::setup::Side) -> String {
    let layer = view(s)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen && layer.side == Some(side))
        .unwrap()
        .id;
    let points = [json!({"x_nm":10 * MM + 400_000,"y_nm":10 * MM - 100_000}), json!({"x_nm":10 * MM + 400_000,"y_nm":10 * MM + 100_000})];
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":false,"stroke_nm":100_000,"expected_revision":s.revision()})).unwrap();
    view(s).drawings().iter().find(|drawing| drawing.layer == layer).unwrap().id.to_string()
}

/// Legend beside a via is checked against the opening the mask Gerber plots for it (#1219):
/// none while the via is covered or tented, both faces when open, and only the uncovered
/// face of a one-sided tent. Each finding names the via and the legend, and the resumable
/// job reports the same.
#[test]
fn silkscreen_clearance_includes_open_via_faces() {
    use crate::board::setup::Side;
    let mut s = two_layers();
    let via = via(&mut s, 10 * MM, 10 * MM);
    let front = legend_beside_via(&mut s, Side::Front);
    let back = legend_beside_via(&mut s, Side::Back);
    let silk = |s: &Session| {
        let report = s.check_design(&json!({})).unwrap();
        assert!(findings(&report, "silkscreen_unavailable").is_empty(), "{report:#}");
        findings(&report, "silkscreen_clearance")
            .into_iter()
            .map(|finding| (finding["message"].as_str().unwrap().to_string(), finding["items"].clone()))
            .collect::<Vec<_>>()
    };
    let named = |legend: &str| {
        let mut items = vec![via.clone(), legend.to_string()];
        items.sort();
        json!(items)
    };
    let front_finding = ("Front silkscreen to solder-mask opening: 0.050 mm, required 0.250 mm".to_string(), named(&front));
    let back_finding = ("Back silkscreen to solder-mask opening: 0.050 mm, required 0.250 mm".to_string(), named(&back));
    assert!(silk(&s).is_empty(), "a via of unspecified protection is covered by mask");

    open_vias(&mut s);
    let found = silk(&s);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.contains(&front_finding) && found.contains(&back_finding), "{found:?}");
    assert_job_matches(&s, &json!({}));

    protect(&mut s, &[&via], "tented_top");
    assert_eq!(silk(&s), vec![back_finding], "only the uncovered back face is open");
    protect(&mut s, &[&via], "tented_bottom");
    assert_eq!(silk(&s), vec![front_finding], "only the uncovered front face is open");
    assert_job_matches(&s, &json!({}));
    for covered in ["tented", "plugged"] {
        protect(&mut s, &[&via], covered);
        assert!(silk(&s).is_empty(), "a {covered} via plots no opening");
    }
}

/// A code is checked square by square like other legend, and its board format also carries the
/// mask rule, which keeps its own format once the code is gone.
#[test]
fn a_code_over_an_open_via_is_found_and_shares_the_mask_rule_format() {
    let mut s = two_layers();
    let via = via(&mut s, 10 * MM, 10 * MM);
    open_vias(&mut s);
    set_rules(&mut s, json!(Values::default()), Some(json!({"min_mask_sliver_nm":100_000}))).unwrap();
    let ruled = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = view(&s)
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen && layer.side == Some(crate::board::setup::Side::Front))
        .unwrap()
        .id;
    let code = json!({"symbology":"qr","content":"A1","module_nm":300_000});
    s.apply(
        ADD_DRAWING,
        &json!({"layer":layer,"points":[{"x_nm":10 * MM,"y_nm":10 * MM}],"closed":false,"code":code,"expected_revision":s.revision()}),
    )
    .unwrap();
    let id = view(&s).drawings().iter().find(|drawing| drawing.code.is_some()).unwrap().id.to_string();
    let report = s.check_design(&json!({})).unwrap();
    let found = findings(&report, "silkscreen_clearance");
    assert_eq!(found.len(), 1, "{report:#}");
    assert!(found[0]["items"].as_array().unwrap().iter().all(|item| *item == json!(via) || *item == json!(id)));
    assert_job_matches(&s, &json!({}));

    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&saved[&crate::persistence::test_board_path(&saved)]).contains("pcbcraft-board/91"));
    assert_eq!(encode_documents(decode_documents(&saved).unwrap()).unwrap(), saved);
    s.apply(crate::board::drawing::DELETE_DRAWING, &json!({"drawing":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), ruled);
}

/// A board whose pad overrides were all reset keeps format 60. The mask rule's format records
/// that, so clearing the rule after a reopen restores the format-60 bytes.
#[test]
fn a_mask_rule_keeps_the_pad_override_marker_across_a_reopen() {
    let mut s = two_layers();
    set_rules(&mut s, json!(Values::default()), None).unwrap();
    let mut project = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(std::sync::Arc::new(project));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let path = crate::persistence::test_board_path(&flagged);
    assert!(String::from_utf8_lossy(&flagged[&path]).contains("pcbcraft-board/60"));

    set_rules(&mut s, json!(Values::default()), Some(json!({"min_mask_sliver_nm":100_000}))).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved);
    let mut s = Session::default();
    s.open_snapshot(reopened);
    set_rules(&mut s, json!(Values::default()), Some(json!({}))).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), flagged);
}

/// The same marker survives while a code selects the board format.
#[test]
fn a_code_keeps_the_pad_override_marker_across_a_reopen() {
    let mut s = two_layers();
    let mut project = (*s.snapshot().unwrap()).clone();
    std::sync::Arc::make_mut(&mut project.board).pad_override_format = true;
    s.open_snapshot(std::sync::Arc::new(project));
    let flagged = encode_documents(s.snapshot().unwrap()).unwrap();
    let layer = view(&s).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Silkscreen).unwrap().id;
    let code = json!({"symbology":"qr","content":"A1","module_nm":300_000});
    let at = json!([{"x_nm":10 * MM,"y_nm":10 * MM}]);
    s.apply(ADD_DRAWING, &json!({"layer":layer,"points":at,"closed":false,"code":code,"expected_revision":s.revision()})).unwrap();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut s = Session::default();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let id = view(&s).drawings().iter().find(|drawing| drawing.code.is_some()).unwrap().id;
    s.apply(crate::board::drawing::DELETE_DRAWING, &json!({"drawing":id,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), flagged);
}

/// A round opening on the front face.
fn disk(owner: usize, x_nm: i64, y_nm: i64, radius: f64) -> silkscreen::Shape {
    let at = Point { x_nm, y_nm };
    opening(owner, Contour::capsule(at, at, radius))
}

/// One opening contour named after its owner.
fn opening(owner: usize, contour: Contour) -> silkscreen::Shape {
    silkscreen::Shape { item: std::sync::Arc::from(format!("opening-{owner}")), owner, contour }
}

/// A sliver pass over the given front openings.
fn sliver_check(front: Vec<silkscreen::Shape>, limit_nm: i64) -> mask::SliverCheck {
    let openings = silkscreen::Openings { faces: [front, Vec::new()], incomplete: Vec::new() };
    mask::SliverCheck::new(openings, &crate::board::rules::SolderMask { min_mask_sliver_nm: Some(limit_nm) })
}

/// Finish a pass in steps of `budget` and return its listed findings in canonical order.
fn finish(mut check: mask::SliverCheck, budget: usize) -> Vec<Violation> {
    let mut found = Findings::new(Page::default());
    while !check.step(budget, &mut found) {}
    found.listed.into_values().collect()
}

/// Openings with curved or cut boundaries are probed and marked in the measured strip, not at
/// their anchor: a third opening over the anchor hides nothing, and one over the strip does.
#[test]
fn strips_beside_analytic_openings_are_probed_between_the_measured_boundaries() {
    use crate::board::arc::{ArcTrack, Direction};
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let land = pcbcraft_geometry::planar::Regions::chamfered_rectangle([4 * MM, 2 * MM], 0, 250_000, [true; 4]).unwrap();
    let chamfered = Contour::from_regions(std::sync::Arc::new(land.place_profile([10 * MM, 10 * MM]).unwrap()), at(10 * MM, 10 * MM));
    let sweep = Contour::circular(&ArcTrack {
        id: Uuid::from_u128(1),
        layer: Uuid::from_u128(2),
        center: at(10 * MM, 10 * MM),
        start: at(13 * MM, 10 * MM),
        end: at(10 * MM, 13 * MM),
        width_nm: 200_000,
        direction: Direction::Clockwise,
    })
    .unwrap();
    // The neighbour leaves a 0.05 mm strip; the cover sits on the contour's anchor.
    let anchor = sweep.arc_geometry().unwrap().midpoint();
    for (contour, neighbour_x, strip_x, cover) in [(chamfered, 12_350_000, 12_025_000, at(10 * MM, 10 * MM)), (sweep, 13_450_000, 13_125_000, anchor)]
    {
        let front = |cover: Option<Point>| {
            let mut front = vec![opening(1, contour.clone()), disk(2, neighbour_x, 10 * MM, 300_000.)];
            front.extend(cover.map(|at| disk(3, at.x_nm, at.y_nm, 300_000.)));
            front
        };
        for cover in [None, Some(cover)] {
            let found = finish(sliver_check(front(cover), 100_000), 1);
            assert_eq!(found.len(), 1, "{cover:?}: {found:?}");
            assert_eq!(found[0].kind, Kind::MaskSliver);
            assert_eq!(found[0].at, at(strip_x, 10 * MM));
            assert_eq!(found[0].items, ["opening-1", "opening-2"]);
            assert_eq!(found[0].message, "Front solder mask sliver 0.050 mm is below the 0.100 mm rule");
        }
        assert!(finish(sliver_check(front(Some(at(strip_x, 10 * MM))), 100_000), 1).is_empty(), "the strip itself is open");
    }
}

/// A mask arc covers the strip it sweeps over, however far its ends are, and covers nothing at
/// its centre.
#[test]
fn an_arc_opening_over_the_strip_covers_it() {
    use crate::board::arc::{ArcTrack, Direction};
    let at = |x_nm, y_nm| Point { x_nm, y_nm };
    let sweep = |y_nm: i64| {
        Contour::circular(&ArcTrack {
            id: Uuid::from_u128(1),
            layer: Uuid::from_u128(2),
            center: at(10_325_000, y_nm),
            start: at(9_325_000, y_nm),
            end: at(11_325_000, y_nm),
            width_nm: 200_000,
            direction: Direction::Clockwise,
        })
        .unwrap()
    };
    let front = |arc: Option<Contour>| {
        let mut front = vec![disk(1, 10 * MM, 10 * MM, 300_000.), disk(2, 10_650_000, 10 * MM, 300_000.)];
        front.extend(arc.map(|arc| opening(3, arc)));
        finish(sliver_check(front, 100_000), 1)
    };
    let between = |found: &[Violation]| found.iter().any(|finding| finding.items == ["opening-1", "opening-2"]);
    assert!(between(&front(None)), "the strip is reported without the arc");
    // One of the two half circles runs through the strip and the other passes 2 mm away.
    let covered = [9 * MM, 11 * MM].map(|y_nm| !between(&front(Some(sweep(y_nm)))));
    assert_eq!(covered.iter().filter(|covered| **covered).count(), 1, "{covered:?}");
    assert!(between(&front(Some(sweep(10 * MM)))), "the arc's centre is not covered");
}

/// Reporting spends the same budget as measuring: one unit never pushes more than one
/// finding, only one object's results are held at a time, and every budget gives the same
/// findings.
#[test]
fn sliver_reporting_is_bounded_per_step_and_holds_one_object() {
    let grid = || (0..36).map(|index| disk(index + 1, (index as i64 % 6) * MM, (index as i64 / 6) * MM, 300_000.)).collect::<Vec<_>>();
    let mut check = sliver_check(grid(), 50 * MM);
    let mut found = Findings::new(Page::default());
    let (mut steps, mut held) = (0, 0);
    loop {
        let before = found.total;
        let done = check.step(1, &mut found);
        assert!(found.total - before <= 1, "one unit reports at most one finding");
        held = held.max(check.held());
        if done {
            break;
        }
        steps += 1;
        assert!(steps < 100_000);
    }
    // 630 pairs, less the 144 whose middle falls on another opening of the grid.
    assert_eq!(found.total, 486);
    assert!(held <= 35, "held {held} results");
    assert_eq!(check.held(), 0);
    let stepped: Vec<_> = found.listed.into_values().collect();
    for budget in [7, 4096] {
        assert_eq!(json!(finish(sliver_check(grid(), 50 * MM), budget)), json!(stepped), "budget={budget}");
    }
}

/// A gap of less than one nanometre is below the board's resolution and counts as touching;
/// a whole nanometre is a strip.
#[test]
fn gaps_below_one_nanometre_count_as_touching() {
    let pair = |distance| vec![disk(1, 0, 0, 300_000.), disk(2, distance, 0, 300_000.5)];
    assert!(finish(sliver_check(pair(600_001), 100_000), 1).is_empty());
    assert_eq!(finish(sliver_check(pair(600_002), 100_000), 1).len(), 1);
}
