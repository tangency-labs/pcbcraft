//! Named net classes from the project file, through the ordinary schematic and board import.

use super::super::{Imported, Report, board, import as import_schematic, project_settings};
use super::{assignments, read_classes, saved_nets};
use crate::Project;
use crate::board::drc::Kind;
use crate::net_classes::Property;
use crate::nets::Anchor;
use crate::persistence::{decode_packed, encode_packed};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// A schematic with one net per entry of `nets`, each joining two one-pin parts: `J1` and `J2`
/// for the first net, `J3` and `J4` for the second, and so on.
fn schematic(nets: usize) -> String {
    let mut text = String::from(
        r#"(kicad_sch (version 20250114) (uuid "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee") (paper "A4")
        (lib_symbols (symbol "T:P" (in_bom yes) (on_board yes)
            (property "Reference" "J" (at 0 2.54 0)) (property "Value" "P" (at 0 -2.54 0))
            (symbol "P_1_1" (rectangle (start -1.27 1.27) (end 1.27 -1.27) (stroke (width 0.254)) (fill (type none)))
                (pin passive line (at 5.08 0 180) (length 3.81) (name "1") (number "1")))))"#,
    );
    for part in 0..nets * 2 {
        let y = 25.4 + part as f64 * 12.7;
        write!(
            text,
            r#"(symbol (lib_id "T:P") (at 50.8 {y} 0) (unit 1) (in_bom yes) (on_board yes) (dnp no)
                (uuid "00000000-0000-4000-8000-{part:012}")
                (property "Reference" "J{}" (at 50.8 {y} 0)) (property "Value" "P" (at 50.8 {y} 0)) (pin "1"))
            (global_label "N{}" (shape passive) (at 55.88 {y} 0))"#,
            part + 1,
            part / 2,
        )
        .unwrap();
    }
    text + r#"(sheet_instances (path "/" (page "1"))))"#
}

/// The matching board: each net is one straight track between its two pads, `gap_mm` from the next
/// net's, so spacing depends only on which nets are neighbours.
fn board_text(nets: &[&str], gap_mm: f64) -> String {
    let mut text = String::from(r#"(kicad_pcb (version 20260206) (layers (0 "F.Cu" signal) (2 "B.Cu" signal))"#);
    for (index, net) in nets.iter().enumerate() {
        let y = 10. + index as f64 * (0.25 + gap_mm);
        for (part, x) in [(index * 2 + 1, 10), (index * 2 + 2, 30)] {
            write!(
                text,
                r#"(footprint "T:P" (layer "F.Cu") (at {x} {y:.3}) (property "Reference" "J{part}")
                    (pad "1" smd circle (at 0 0) (size 0.25 0.25) (layers "F.Cu") (net "{net}")))"#
            )
            .unwrap();
        }
        write!(text, r#"(segment (start 10 {y:.3}) (end 30 {y:.3}) (width 0.25) (layer "F.Cu") (net "{net}"))"#).unwrap();
    }
    text + ")"
}

/// A named class with a clearance and a priority.
fn class(name: &str, clearance_mm: f64, priority: i64) -> Value {
    json!({"name": name, "clearance": clearance_mm, "priority": priority})
}

/// Project settings with a 0.2 mm `Default` class, `classes` and the patterns assigning them.
fn settings(classes: &[Value], patterns: &[(&str, &str)]) -> Value {
    let mut all = vec![json!({"name": "Default", "clearance": 0.2, "track_width": 0.25, "via_diameter": 0.8, "via_drill": 0.4})];
    all.extend_from_slice(classes);
    let patterns: Vec<_> = patterns.iter().map(|(class, pattern)| json!({"netclass": class, "pattern": pattern})).collect();
    json!({
        "board": {"design_settings": {"rules": {"min_clearance": 0.0, "min_track_width": 0.1}}},
        "net_settings": {"classes": all, "meta": {"version": 4}, "netclass_assignments": null, "netclass_patterns": patterns}
    })
}

/// Import a board with these nets, `gap_mm` apart, under `settings`.
fn import(nets: &[&str], gap_mm: f64, settings: &Value) -> Imported {
    let schematic = import_schematic(&schematic(nets.len()), "Classes").unwrap();
    board::import_with_settings(schematic, &board_text(nets, gap_mm), Some(settings)).unwrap()
}

/// The names of the classes on the net of part `reference`.
fn classes_on(project: &Project, reference: &str) -> Vec<String> {
    let terminals = project.classified_terminals().unwrap();
    let Some((_, id)) = terminals.iter().find(|((part, _), _)| project.components[part].reference() == reference) else { return Vec::new() };
    let record = project.net_registry.record(*id).unwrap();
    let mut names: Vec<_> = record.class_bindings.iter().map(|binding| project.net_classes().get(binding.class).unwrap().name.clone()).collect();
    names.sort();
    names
}

/// Every clearance finding under the board's own rules.
fn clearance_findings(project: &Project) -> Vec<String> {
    let view = project.boards().next().unwrap();
    let report = view.check_design(view.effective_rules().values);
    report.violations.into_iter().filter(|violation| violation.kind == Kind::Clearance).map(|violation| violation.message).collect()
}

fn has_note(imported: &Imported, text: &str) -> bool {
    imported.report.notes().any(|(note, _)| note.contains(text))
}

/// The spacing KiCad reports against the class is reported after import, and after a save (#2005).
#[test]
fn class_clearance_is_checked_after_import() {
    let isolated = [class("Isolated", 1.0, 0)];
    let nets = ["NET_A", "NET_B"];
    let unassigned = import(&nets, 0.6, &settings(&isolated, &[]));
    assert_eq!(clearance_findings(&unassigned.project), Vec::<String>::new());

    let imported = import(&nets, 0.6, &settings(&isolated, &[("Isolated", "NET_A")]));
    let reopened = decode_packed(&encode_packed(imported.project.clone()).unwrap()).unwrap().project;
    for project in [&imported.project, &reopened] {
        assert_eq!(classes_on(project, "J1"), ["Isolated"]);
        assert_eq!(classes_on(project, "J3"), Vec::<String>::new());
        let findings = clearance_findings(project);
        assert!(!findings.is_empty());
        assert!(findings.iter().all(|message| message.contains("0.600 mm is below the 1.000 mm rule")), "{findings:?}");
    }
    assert!(!imported.report.notes().any(|(note, _)| note.contains("net class")), "{:?}", imported.report);
    // Far enough apart for the class, nothing is reported.
    let apart = import(&nets, 1.0, &settings(&isolated, &[("Isolated", "NET_A")]));
    assert_eq!(clearance_findings(&apart.project), Vec::<String>::new());
}

/// KiCad takes each value from the first class by priority, then name. Native classes would take
/// the largest clearance, so a net where that differs gets a combined class.
#[test]
fn several_classes_on_a_net_keep_the_values_kicad_uses() {
    let wide = json!({"name": "Wide", "track_width": 0.5, "priority": 0});
    let classes = [class("Hi", 0.5, 0), class("Lo", 1.0, 1), wide, class("Alpha", 0.3, 1)];
    let patterns = [("Hi", "BOTH"), ("Lo", "BOTH"), ("Lo", "ONE"), ("Lo", "SPLIT"), ("Wide", "SPLIT"), ("Lo", "TIED"), ("Alpha", "TIED")];
    let imported = import(&["BOTH", "ONE", "SPLIT", "TIED"], 2.0, &settings(&classes, &patterns));
    let project = &imported.project;
    assert_eq!(classes_on(project, "J1"), ["Hi + Lo"]);
    assert_eq!(classes_on(project, "J3"), ["Lo"]);
    // Neither class sets what the other does, so both stay editable on their own.
    assert_eq!(classes_on(project, "J5"), ["Lo", "Wide"]);
    assert_eq!(classes_on(project, "J7"), ["Alpha + Lo"]);
    let clearance = |name: &str| {
        let class = project.net_classes().definitions.iter().find(|class| class.name == name).unwrap();
        class.rules.get(&Property::ClearanceNm).copied()
    };
    assert_eq!(clearance("Hi + Lo"), Some(500_000));
    assert_eq!(clearance("Alpha + Lo"), Some(300_000));
    assert_eq!(clearance("Lo"), Some(1_000_000));
    assert_eq!(clearance("Wide"), None);
    assert!(has_note(&imported, "one combined class \"Hi + Lo\""), "{:?}", imported.report);
    assert!(!has_note(&imported, "Lo + Wide") && !has_note(&imported, "Wide + Lo"), "{:?}", imported.report);
}

/// Exact assignments, and the two older layouts KiCad still reads: a net list inside the class,
/// and classes that rank in the order they are written.
#[test]
fn assignments_and_older_project_files_are_read() {
    let nets = ["NET_A", "/sub/NET_B", "NET_C"];
    let mut current = settings(&[class("Hi", 0.5, 0), class("Lo", 1.0, 1)], &[]);
    current["net_settings"]["netclass_assignments"] =
        json!({"NET_A": ["Lo"], "/sub/NET_B": "Hi", "NET_*": ["Hi"], "GONE": ["Hi"], "NET_C": ["Missing"]});
    let project = import(&nets, 2.0, &current).project;
    assert_eq!(classes_on(&project, "J1"), ["Lo"]);
    assert_eq!(classes_on(&project, "J3"), ["Hi"]);
    assert_eq!(classes_on(&project, "J5"), Vec::<String>::new());

    let beta = json!({"name": "Beta", "clearance": 1.0, "nets": ["NET_A"]});
    let alpha = json!({"name": "Alpha", "clearance": 0.5});
    let mut listed = settings(&[beta, alpha], &[("Alpha", "NET_C"), ("Beta", "NET_C")]);
    for (version, first) in [(2, vec!["Beta"]), (3, vec![]), (4, vec![])] {
        listed["net_settings"]["meta"]["version"] = json!(version);
        let project = import(&nets, 2.0, &listed).project;
        assert_eq!(classes_on(&project, "J1"), first, "version {version}");
        // By written order Beta's larger clearance counts, as it does with both classes; by
        // name Alpha's smaller one does.
        let expected: &[&str] = if version < 4 { &["Alpha", "Beta"] } else { &["Alpha + Beta"] };
        assert_eq!(classes_on(&project, "J5"), expected, "version {version}");
    }
}

/// What a native class can't hold is named with its class.
#[test]
fn unsupported_class_content_is_reported() {
    let mut paired = class("Pair", 0.4, 0);
    paired["diff_pair_gap"] = json!(0.2);
    let huge = json!({"name": "Huge", "clearance": 1e9, "via_diameter": 0.6, "via_drill": 0.6, "priority": 0});
    let deep = json!({"name": "Deep", "via_diameter": 10.0, "via_drill": 9.9, "priority": 0});
    // KiCad reads the last of two classes with one name, so the first one's gaps don't matter.
    let replaced = json!({"name": "Twice", "clearance": 0.01, "track_width": 1e9});
    let classes = [paired, class("Fine", 0.1, 0), class(" Untrimmed", 0.5, 0), huge, deep, replaced, class("Twice", 0.5, 0)];
    let imported = import(&["NET_A", "NET_B"], 0.15, &settings(&classes, &[("Fine", "NET_*"), ("Pair", "(X|NET)_A")]));
    for note in [
        "KiCad net class differential-pair and microvia sizes left out",
        "KiCad net class \"Fine\": its 0.10 mm clearance is below the board default, so its nets keep 0.20 mm",
        "KiCad net class \" Untrimmed\" left out",
        "KiCad net class \"Huge\": clearance outside native limits left out",
        "KiCad net class \"Pair\": pattern \"(X|NET)_A\" uses an expression the import can't read",
        "KiCad net class \"Deep\": via size left out",
    ] {
        assert!(has_note(&imported, note), "{note}: {:?}", imported.report);
    }
    assert!(!has_note(&imported, "Twice"), "{:?}", imported.report);
    let huge = imported.project.net_classes().definitions.iter().find(|class| class.name == "Huge").unwrap();
    assert_eq!(huge.rules.get(&Property::ClearanceNm), None);
    // The via keeps copper around its drill, as the board's own default sizes do.
    assert!(huge.rules[&Property::PreferredViaDiameterNm] > huge.rules[&Property::PreferredViaDrillNm]);
    let findings = clearance_findings(&imported.project);
    assert!(!findings.is_empty() && findings.iter().all(|message| message.contains("0.200 mm rule")), "{findings:?}");
}

/// The same source gives the same project, and a board edit keeps the class IDs (#1110).
#[test]
fn class_ids_follow_the_class_and_not_the_board() {
    let settings = settings(&[class("Hi", 0.5, 0), class("Lo", 1.0, 1)], &[("Hi", "NET_A"), ("Lo", "NET_*")]);
    let nets = ["NET_A", "NET_B"];
    let first = import(&nets, 0.6, &settings).project;
    assert_eq!(classes_on(&first, "J1"), ["Hi + Lo"]);
    assert_eq!(encode_packed(first.clone()).unwrap(), encode_packed(import(&nets, 0.6, &settings).project).unwrap());
    let moved = import(&nets, 0.7, &settings).project;
    assert_eq!(moved.net_classes(), first.net_classes());
    assert_eq!(moved.net_registry, first.net_registry);
}

/// A pattern in the form of KiCad's own net names covers the net and says nothing. One that isn't
/// fully read keeps the net it covers and is still named, since it may cover others.
#[test]
fn a_partly_read_pattern_is_reported_beside_its_match() {
    let nets = ["Net-(J1-Pad1)", "NET_A?(B|C)"];
    let imported = import(&nets, 2.0, &settings(&[class("Wide", 1.0, 0)], &[("Wide", nets[0]), ("Wide", nets[1])]));
    assert_eq!(classes_on(&imported.project, "J1"), ["Wide"]);
    assert_eq!(classes_on(&imported.project, "J3"), ["Wide"]);
    assert!(has_note(&imported, "pattern \"NET_A?(B|C)\" uses an expression the import can't read"), "{:?}", imported.report);
    assert!(!has_note(&imported, "Pad1"), "{:?}", imported.report);
}

/// The work counts reading each pattern and testing every character of the net names. A pattern
/// that doesn't fit is named, and the smaller ones and exact names after it still apply.
#[test]
fn patterns_past_the_work_limit_are_left_out() {
    let long = "N".repeat(150);
    let anchors = saved_anchors();
    let nets = BTreeMap::from([(long.as_str(), anchors[0].clone()), ("A", anchors[1].clone()), ("B", anchors[0].clone())]);
    let patterns = settings(&[class("Hi", 1.0, 0)], &[("Hi", "N+"), ("Hi", "?"), ("Hi", "B")]);
    let mut report = Report::default();
    let classes = read_classes(&patterns["net_settings"], None, &mut report);
    // For the names' 155 characters, `N+` takes 2,000 steps to read and (4 + 9) * 155 to test, `?`
    // 1,000 and 4 * 155, and `B` 1,000 to read.
    for (limit, expected, noted) in [
        (4_015, vec!["B", long.as_str()], true),
        (4_014, vec!["A", "B"], true),
        (3_619, vec!["B"], true),
        (5_635, vec!["A", "B", long.as_str()], false),
    ] {
        let mut report = Report::default();
        let assigned = assignments(&patterns["net_settings"], &classes, &nets, limit, &mut report);
        assert_eq!(assigned.keys().copied().collect::<Vec<_>>(), expected, "{limit}");
        assert_eq!(report.notes().any(|(note, _)| note.contains("too many to compare")), noted, "{limit}");
    }
}

/// A pad of each of the nets `NET_A` and `NET_B`, as the import saves them.
fn saved_anchors() -> Vec<Anchor> {
    let project = import(&["NET_A", "NET_B"], 2.0, &settings(&[class("Hi", 1.0, 0)], &[("Hi", "NET_*")])).project;
    ["J1", "J3"]
        .iter()
        .map(|reference| {
            let terminals = project.classified_terminals().unwrap();
            let (_, id) = terminals.iter().find(|((part, _), _)| project.components[part].reference() == *reference).unwrap();
            project.net_registry.record(*id).unwrap().primary.clone()
        })
        .collect()
}

/// Class nets leave room for the nets of the zones. A pad of a net that is counted already doesn't
/// count again, and without room every assignment is left out and reported.
#[test]
fn class_nets_leave_room_for_the_zones() {
    let project = import(&["NET_A", "NET_B"], 2.0, &settings(&[class("Hi", 1.0, 0)], &[])).project;
    assert!(project.net_registry.records.is_empty());
    let [net_a, net_b] = saved_anchors().try_into().unwrap();
    let other = project.components.iter().find(|(id, part)| **id != net_a.object && ["J1", "J2"].contains(&part.reference())).unwrap();
    let same_net = Anchor { object: *other.0, ..net_a.clone() };
    let nets = BTreeMap::from([("NET_A", net_a)]);
    for (zone, limit, fits) in [(same_net, 1, true), (net_b.clone(), 1, false), (net_b, 2, true)] {
        let assigned = BTreeMap::from([("NET_A", BTreeSet::from(["Hi"]))]);
        let (mut candidate, mut report) = ((*project).clone(), Report::default());
        let saved = saved_nets(&mut candidate, &nets, assigned, BTreeSet::from([zone]), limit, &mut report);
        assert_eq!(saved.len(), usize::from(fits), "{limit}");
        assert_eq!(candidate.net_registry.records.len(), usize::from(fits), "only the class's own net is saved");
        assert_eq!(report.notes().any(|(note, _)| note.contains("nets of the copper zones")), !fits, "{limit}");
    }
}

/// Without a board there are no KiCad net names to assign, so only the classes are created.
#[test]
fn classes_without_a_board_wait_for_their_nets() {
    let mut imported = import_schematic(&schematic(1), "Classes").unwrap();
    project_settings::apply(&mut imported, &settings(&[class("Isolated", 1.0, 0)], &[("Isolated", "NET_A")])).unwrap();
    let project = decode_packed(&encode_packed(imported.project.clone()).unwrap()).unwrap().project;
    let names: Vec<_> = project.net_classes().definitions.iter().map(|class| class.name.as_str()).collect();
    assert_eq!(names, ["Isolated"]);
    assert_eq!(classes_on(&project, "J1"), Vec::<String>::new());
    assert!(has_note(&imported, "net class assignments left out"), "{:?}", imported.report);
}
