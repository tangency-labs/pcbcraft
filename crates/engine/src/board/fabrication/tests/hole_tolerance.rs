//! Drill tools of holes with a tolerance or press-fit.

use super::*;
use crate::{
    authoring::{Action, Primitive},
    board::{
        definition::CircularNpth,
        finished_hole::{FinishedHole, Tolerance},
    },
};

const FIT: FinishedHole = FinishedHole { tolerance: Some(Tolerance { plus_nm: 90_000, minus_nm: 60_000 }), press_fit: true };
const PIN: FinishedHole = FinishedHole { tolerance: Some(Tolerance { plus_nm: 50_000, minus_nm: 0 }), press_fit: false };

/// Two plated 1 mm holes, of which pad 2 has `requirements`, and two 2 mm non-plated holes, of
/// which the second has `pin`.
fn fixture(requirements: Option<FinishedHole>, pin: Option<FinishedHole>) -> Session {
    let hole =
        |x_nm, finished_hole| CircularNpth { center: Point { x_nm, y_nm: 5_000_000 }, diameter_nm: 2_000_000, machining: Vec::new(), finished_hole };
    build_footprint_fixture(
        &std::array::from_fn::<_, 2, _>(|_| (PadShape::Circle, 2_000_000, 2_000_000, 0, 0)),
        (0, false),
        (Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 3_000_000, y_nm: 0 }),
        (Point { x_nm: 30_000_000, y_nm: 25_000_000 }, Some(0)),
        None,
        &[hole(0, None), hole(3_000_000, pin)],
        |editor| {
            let (object, pad) = editor
                .snapshot()
                .objects
                .iter()
                .find_map(|(id, object)| match object {
                    Primitive::Pad { pad } if pad.number == "2" => Some((*id, pad.clone())),
                    _ => None,
                })
                .unwrap();
            let primitive = Primitive::Pad { pad: crate::board::definition::RectPad { finished_hole: requirements, ..pad } };
            if requirements.is_some() {
                editor.execute(editor.revision(), Action::Replace { object, primitive }).unwrap();
            }
        },
    )
}

/// The drill table lines of a file: each tool declaration and the attributes around it.
fn tool_table(text: &str) -> Vec<&str> {
    text.lines().skip_while(|line| *line != "METRIC").skip(1).take_while(|line| *line != "%").collect()
}

/// Holes of one size with different requirements are separate tools in the drill files, separate
/// rows in the drill chart and separate tools in the manufacturing preview. Without requirements
/// the same holes share a tool and the files carry no tool attributes.
#[test]
fn holes_of_one_size_with_different_tolerances_are_separate_tools() {
    let s = fixture(Some(FIT), Some(PIN));
    let fabrication = view(&s).fabrication().unwrap();
    let (plated, non_plated) = (file(&fabrication.files, "-PTH.drl"), file(&fabrication.files, "-NPTH.drl"));
    assert_eq!(
        tool_table(plated),
        ["T1C1.000", "; #@! TA.AperFunction,ComponentDrill,PressFit", "; #@! TA.DrillTolerance,0.09,0.06", "T2C1.000", "; #@! TD"]
    );
    assert_eq!(tool_table(non_plated), ["T1C2.000", "; #@! TA.DrillTolerance,0.05,0", "T2C2.000", "; #@! TD"]);
    let rows: Vec<_> = fabrication.drill_chart.rows.iter().map(|row| (row.plating, row.tool, row.finished_hole, row.count)).collect();
    let chart = [
        (DrillPlating::Plated, 1, None, 1),
        (DrillPlating::Plated, 2, Some(FIT), 1),
        (DrillPlating::NonPlated, 1, None, 1),
        (DrillPlating::NonPlated, 2, Some(PIN), 1),
    ];
    assert_eq!(rows, chart);
    let package = review::Package::read(&zip(&fabrication.files).unwrap()).unwrap();
    for (text, role, expected) in
        [(plated, review::LayerRole::PlatedDrill, [None, Some(FIT)]), (non_plated, review::LayerRole::NonPlatedDrill, [None, Some(PIN)])]
    {
        read_xnc(text).unwrap();
        let layer = package.layers.iter().find(|layer| layer.role == role).unwrap();
        assert_eq!(layer.tools.iter().map(|tool| tool.finished_hole).collect::<Vec<_>>(), expected);
    }

    let plain = view(&fixture(None, None)).fabrication().unwrap();
    assert_eq!(tool_table(file(&plain.files, "-PTH.drl")), ["T1C1.000"]);
    assert_eq!(tool_table(file(&plain.files, "-NPTH.drl")), ["T1C2.000"]);
    assert!(!serde_json::to_string(&plain.drill_chart).unwrap().contains("finished_hole"));
}

/// Reassigning a hit between equal-diameter tools leaves both the diameter and total count unchanged.
#[test]
fn drill_census_distinguishes_same_size_tools() {
    let s = fixture(Some(FIT), Some(PIN));
    let clean = view(&s).fabrication().unwrap().drill_census.unwrap();
    assert!(clean.matched);
    assert_eq!(clean.entries.len(), 4);
    let changed = view(&s)
        .fabrication_with_drill_hook(|_, npth| {
            let text = npth.as_mut().unwrap();
            *text = text.replacen("\nT2\n", "\nT1\n", 1);
        })
        .unwrap()
        .drill_census
        .unwrap();
    assert!(!changed.matched);
    assert!(changed.parse_errors.is_empty());
    assert_eq!(changed.file_non_plated_total, Some(changed.board_non_plated_total));
    let counts: Vec<_> = changed.mismatches.iter().map(|row| (row.plating, row.tool, row.board_count, row.file_count)).collect();
    assert_eq!(counts, [(DrillPlating::NonPlated, 1, 1, Some(2)), (DrillPlating::NonPlated, 2, 1, Some(0))]);
}

/// A board-local pad edit keeps the footprint's requirements: they are neither copied into the
/// board nor changed there, and the overridden hole must still fit them.
#[test]
fn a_board_pad_override_keeps_the_library_requirements() {
    use crate::persistence::{decode_documents, encode_documents};
    let mut s = fixture(Some(FIT), None);
    let footprint = view(&s).footprints().next().unwrap().id;
    let default = view(&s).pad_properties(&footprint, "2").unwrap().default.clone();
    let mut edit = |change: &dyn Fn(&mut crate::board::definition::RectPad)| {
        let mut pad = default.clone();
        change(&mut pad);
        s.apply("pcb.set_pad_properties", &json!({"footprint":footprint,"pad":"2","properties":pad,"expected_revision":s.revision()}))
            .map(|_| s.snapshot().unwrap())
    };
    let refused = edit(&|pad| pad.finished_hole = Some(PIN)).unwrap_err();
    assert!(format!("{refused:?}").contains("in the footprint definition"), "{refused:?}");
    let refused = edit(&|pad| pad.drill_nm = Some(50_000)).unwrap_err();
    assert!(format!("{refused:?}").contains("smaller than the hole"), "{refused:?}");
    let project = edit(&|pad| pad.drill_nm = Some(1_200_000)).unwrap();
    let documents = encode_documents(project).unwrap();
    let board = String::from_utf8_lossy(&documents[&crate::persistence::test_board_path(&documents)]).into_owned();
    assert!(!board.contains("finished_hole"));
    let mut reopened = Session::default();
    reopened.open_snapshot(decode_documents(&documents).unwrap());
    let rows = view(&reopened).fabrication().unwrap().drill_chart.rows;
    assert!(rows.iter().any(|row| row.diameter_nm == 1_200_000 && row.finished_hole == Some(FIT)), "{rows:?}");
}

/// A toleranced hole off the 0.001 mm grid keeps its finished interval: the tolerance is written
/// from the rounded tool size. A tolerance narrower than the rounding is refused.
#[test]
fn a_rounded_tool_keeps_the_finished_interval() {
    let tolerance = |plus_nm, minus_nm| Some(FinishedHole { tolerance: Some(Tolerance { plus_nm, minus_nm }), press_fit: false });
    let refused = written_finished(tolerance(1, 1), 1_000_499, 1_000_000, "Hole").unwrap_err();
    assert!(refused.contains("lies outside it"), "{refused}");
    // [999_999, 1_000_500] nm, rounded down to 1 mm.
    assert_eq!(written_finished(tolerance(1, 500), 1_000_499, 1_000_000, "Hole"), Ok(tolerance(500, 1)));
    // [1_000_400, 1_001_100] nm, rounded up to 1.001 mm.
    assert_eq!(written_finished(tolerance(600, 100), 1_000_500, 1_001_000, "Hole"), Ok(tolerance(100, 600)));
    assert_eq!(written_finished(Some(FIT), 1_000_000, 1_000_000, "Hole"), Ok(Some(FIT)));
    assert_eq!(written_finished(None, 1_000_499, 1_000_000, "Hole"), Ok(None));
}
