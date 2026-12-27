//! Blind and buried vias in a fabrication package: a plated drill file for each pair of copper
//! layers, via copper only where a via reaches, and a test netlist that probes only the faces.
use super::*;
use crate::board::fabrication::{review::test_netlist::read, test_netlist::SUFFIX};

const MM: i64 = 1_000_000;

/// A four-layer board with, 2 mm apart on one row: a through via, a blind via from Top to Inner 1,
/// a buried via from Inner 1 to Inner 2 and a blind via from Inner 2 to Bottom.
fn span_board() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    for (index, span) in [None, Some([0, 1]), Some([1, 2]), Some([2, 3])].into_iter().enumerate() {
        let at = Point { x_nm: 2 * MM * index as i64, y_nm: 0 };
        let mut params = json!({"at": at, "expected_revision": s.revision()});
        if let Some([start, end]) = span {
            params["span"] = json!({"start": stack[start], "end": stack[end]});
        }
        s.apply(crate::ADD_VIA, &params).unwrap();
    }
    outline(&mut s);
    s
}

/// Each layer pair gets its own plated drill file, named and described by its layers, and the
/// census counts every file. Copper layers flash only the vias that reach them.
#[test]
fn each_layer_pair_gets_its_own_plated_drill_file() {
    let s = span_board();
    let fabrication = view(&s).fabrication().unwrap();
    let file =
        |suffix: &str| fabrication.files.iter().find(|file| file.name.ends_with(suffix)).unwrap_or_else(|| panic!("no {suffix}")).contents.as_str();
    let hits = |text: &str| text.lines().filter(|line| line.starts_with('X')).count();
    for (suffix, function) in [
        ("-PTH.drl", "Plated,1,4,PTH"),
        ("-PTH-L1-L2.drl", "Plated,1,2,Blind"),
        ("-PTH-L2-L3.drl", "Plated,2,3,Buried"),
        ("-PTH-L3-L4.drl", "Plated,3,4,Blind"),
    ] {
        let text = file(suffix);
        assert!(text.contains(&format!("; #@! TF.FileFunction,{function}\n")), "{text}");
        assert_eq!(hits(text), 1, "{text}");
    }
    let census = fabrication.drill_census.clone().unwrap();
    assert!(census.matched, "{census:?}");
    assert_eq!((census.board_plated_total, census.file_plated_total), (4, Some(4)));
    let layers: Vec<_> = fabrication.drill_chart.rows.iter().map(|row| row.layers).collect();
    assert_eq!(layers, [None, Some([1, 2]), Some([2, 3]), Some([3, 4])]);
    let flashes = |layer: usize| {
        let function = format!("%TF.FileFunction,Copper,L{layer},");
        fabrication.files.iter().find(|file| file.contents.contains(&function)).unwrap().contents.matches("D03*").count()
    };
    assert_eq!([1, 2, 3, 4].map(flashes), [2, 3, 3, 2]);
}

/// The package reviewer reads the blind and buried via files, and the test netlist lists the
/// through via as a hole and each blind via as a land on its own face. The buried via has nothing
/// to probe.
#[test]
fn the_reviewer_and_the_test_netlist_read_blind_and_buried_vias() {
    let s = span_board();
    let mut configuration = full_recipe(&s, "kit");
    configuration["test_netlist"] = json!(true);
    let params = json!({"configuration": configuration});
    let package = review::Package::read(s.export_fabrication_archive(&params).unwrap().bytes()).unwrap();
    let plated: Vec<_> =
        package.layers.iter().filter(|layer| layer.role == review::LayerRole::PlatedDrill).map(|layer| layer.name.as_str()).collect();
    assert_eq!(plated, ["kit-PTH.drl", "kit-PTH-L1-L2.drl", "kit-PTH-L2-L3.drl", "kit-PTH-L3-L4.drl"]);
    let files = s.export_fabrication(&params).unwrap();
    let text = &files.iter().find(|file| file.name == format!("kit{SUFFIX}")).unwrap().contents;
    read(text, &mut 100_000).unwrap();
    let vias: Vec<_> =
        text.lines().filter(|line| line.starts_with("317") || line.starts_with("327")).map(|line| (&line[..3], line.contains("A00X"))).collect();
    assert_eq!(vias.len(), 3, "{text}");
    assert_eq!(vias.iter().filter(|(code, through)| *code == "317" && *through).count(), 1, "{text}");
    assert_eq!(vias.iter().filter(|(code, through)| *code == "327" && !*through).count(), 2, "{text}");
}

/// A blind or buried via file cannot drill a hole of the test netlist: without the through drill
/// file, the netlist's holes are reported unverified rather than matched against via spans.
#[test]
fn a_layer_pair_file_does_not_verify_test_netlist_holes() {
    let s = span_board();
    let mut configuration = full_recipe(&s, "kit");
    configuration["test_netlist"] = json!(true);
    let files: Vec<_> =
        s.export_fabrication(&json!({"configuration": configuration})).unwrap().into_iter().filter(|file| file.name != "kit-PTH.drl").collect();
    let package = review::Package::read(&zip(&files).unwrap()).unwrap();
    assert!(package.layers.iter().any(|layer| layer.drilled.is_some()));
    assert!(
        package.findings.iter().any(|finding| matches!(finding, review::Finding::UnverifiedNetlistHoles { plated: true, .. })),
        "{:#?}",
        package.findings
    );
}

/// A via protection schedule finds a blind via's hit only in the layer-pair file whose name
/// gives the span its header names: renamed to another pair, the file no longer counts.
#[test]
fn via_protection_reads_a_layer_pair_file_only_under_its_own_name() {
    let mut s = span_board();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(
        crate::board::via_protection::SET_VIA_PROTECTION,
        &json!({"board": board, "board_default": true, "protection": "filled", "expected_revision": s.revision()}),
    )
    .unwrap();
    let files = s.export_fabrication(&json!({})).unwrap();
    assert!(files.iter().any(|file| file.name.ends_with(crate::board::fabrication::via_schedule::SUFFIX)));
    review::Package::read(&zip(&files).unwrap()).unwrap();
    let mut renamed = files.clone();
    let span = renamed.iter_mut().find(|file| file.name.ends_with("-PTH-L1-L2.drl")).unwrap();
    span.name = span.name.replace("-PTH-L1-L2.drl", "-PTH-L1-L3.drl");
    let error = review::Package::read(&zip(&renamed).unwrap()).unwrap_err();
    assert!(error.contains("Via protection schedule references a via absent"), "{error}");
}

/// A default package always holds the through drill file, so a blind or buried via file does not
/// stand in for a missing one in the package review.
#[test]
fn a_layer_pair_file_does_not_stand_in_for_the_through_drill_file() {
    let s = span_board();
    let files = s.export_fabrication(&json!({})).unwrap();
    let complete = review::Package::read(&zip(&files).unwrap()).unwrap();
    assert!(!complete.findings.contains(&review::Finding::MissingPlatedDrill), "{:#?}", complete.findings);
    let without: Vec<_> = files.into_iter().filter(|file| !file.name.ends_with("-PTH.drl")).collect();
    let package = review::Package::read(&zip(&without).unwrap()).unwrap();
    assert!(package.layers.iter().any(|layer| layer.drilled.is_some()));
    assert!(package.findings.contains(&review::Finding::MissingPlatedDrill), "{:#?}", package.findings);
}

/// IPC-2581 writes one drill layer through the board, so it still stops at a blind or buried via.
#[test]
fn ipc_2581_still_refuses_blind_and_buried_vias() {
    let mut s = span_board();
    let error = s.execute(crate::board::fabrication::ipc2581::EXPORT_IPC2581, &json!({})).unwrap_err().to_string();
    assert!(error.contains("blind or buried"), "{error}");
}

/// A package with a drill file for every pair of copper layers of a 12-layer board opens again:
/// the reader's member limit counts the layer-pair files a board can have.
#[test]
fn a_package_with_many_layer_pair_files_opens() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 12, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    let pairs: Vec<[usize; 2]> = (0..12).flat_map(|first| (first + 1..12).map(move |last| [first, last])).filter(|pair| *pair != [0, 11]).collect();
    for (index, [first, last]) in pairs.iter().enumerate() {
        let at = Point { x_nm: (index as i64 % 10) * 2 * MM, y_nm: (index as i64 / 10) * 2 * MM };
        let span = json!({"start": stack[*first], "end": stack[*last]});
        s.apply(crate::ADD_VIA, &json!({"at": at, "span": span, "expected_revision": s.revision()})).unwrap();
    }
    let files = s.export_fabrication(&json!({})).unwrap();
    assert!(files.len() > 80, "{}", files.len());
    let package = review::Package::read(&zip(&files).unwrap()).unwrap();
    let plated = package.layers.iter().filter(|layer| layer.role == review::LayerRole::PlatedDrill).count();
    assert_eq!(plated, pairs.len() + 1);
}
