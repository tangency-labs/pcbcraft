#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{LossKind, LossReport, LossRouter, LossRules, LostObject, Outcome, Point, Replacement, ReplacementSource, route};
use crate::framing::{Dialect, Limits, Record, Records};
use crate::values::ValueProblem;

/// A two-stack board: a multi-line note, a TrueType text, a stroke text, a board-shape region
/// without vertices for each stack and one region that keeps its vertices.
const BOARD: &[u8] = b"|KIND=Board|VERSION=5.01\r\n\
|KIND=Text|TRUETYPE=FALSE|X=100mil|Y=100mil|TEXT=Fabrication notes\r\n2. Finish ENIG\r\n3. Board 1.6 mm|HEIGHT=40mil\r\n\
|KIND=Text|TRUETYPE=TRUE|FONTNAME=Arial|X=200mil|Y=100mil|TEXT=AQ03TT|CHARS=65,81,48,51,84,84\r\n\
|KIND=Text|TRUETYPE=FALSE|X=300mil|Y=100mil|TEXT=R1\r\n\
|KIND=BoardRegion|STACK=Rigid|CUTOUT=FALSE\r\n\
|KIND=BoardRegion|STACK=Flex|CUTOUT=FALSE\r\n\
|KIND=BoardRegion|STACK=Rigid|CUTOUT=TRUE|V0X=0.000000|V0Y=0.000000\r\n";

/// The rules for the synthetic board: TrueType texts and board regions without a first vertex.
fn rules() -> LossRules {
    LossRules::new().with_flag_rule(LossKind::TrueTypeText, "Text", "TRUETYPE").with_missing_property_rule(
        LossKind::RegionWithoutVertices,
        "BoardRegion",
        "V0X",
    )
}

/// The board's records, framed with multi-line `TEXT`.
fn records(text: &[u8]) -> Vec<Record> {
    let dialect = Dialect::new().with_kind_property("KIND").with_multi_line_property("TEXT");
    Records::new(text, dialect, Limits::default()).collect::<Result<_, _>>().unwrap()
}

/// A square outline of side `side` nm at the origin.
fn square(side: i64) -> Vec<Point> {
    vec![Point { x: 0, y: 0 }, Point { x: side, y: 0 }, Point { x: side, y: side }, Point { x: 0, y: side }]
}

/// A stub source that holds the objects of one loss kind with the listed ordinals.
struct Stub {
    name: &'static str,
    loss: LossKind,
    ordinals: &'static [u64],
}

impl ReplacementSource for Stub {
    fn name(&self) -> &str {
        self.name
    }

    fn replace(&self, object: &LostObject, _record: &Record) -> Option<Replacement> {
        (object.loss == self.loss && self.ordinals.contains(&object.ordinal))
            .then(|| Replacement::Outlines(vec![square(1_000_000 * (i64::try_from(object.ordinal).unwrap() + 1))]))
    }
}

const BINARY: Stub = Stub { name: "binary board", loss: LossKind::TrueTypeText, ordinals: &[0] };
const GERBER: Stub = Stub { name: "Gerber X2 export", loss: LossKind::RegionWithoutVertices, ordinals: &[0, 1] };

/// The loss kind, ordinal, line and outcome of each routed object, for compact assertions.
fn summary(report: &LossReport) -> Vec<(LossKind, u64, u64, Option<String>)> {
    report
        .objects
        .iter()
        .map(|routed| {
            let source = match &routed.outcome {
                Outcome::FromSource { source, .. } => Some(source.clone()),
                Outcome::SourceLossy => None,
            };
            (routed.object.loss, routed.object.ordinal, routed.object.line, source)
        })
        .collect()
}

/// Without a replacement source, the TrueType text and both vertex-less regions are source lossy.
#[test]
fn lost_objects_without_a_source_are_source_lossy() {
    let records = records(BOARD);
    let report = route(&records, &rules(), &[]).unwrap();
    assert_eq!(
        summary(&report),
        vec![(LossKind::TrueTypeText, 0, 5, None), (LossKind::RegionWithoutVertices, 0, 7, None), (LossKind::RegionWithoutVertices, 1, 8, None),]
    );
    assert_eq!(report.source_lossy().count(), 3);
    assert!(!report.can_sign_off());
}

/// With the replacement sources present, each lost object is taken from the source holding it.
#[test]
fn lost_objects_are_taken_from_their_replacement_sources() {
    let records = records(BOARD);
    let report = route(&records, &rules(), &[&BINARY, &GERBER]).unwrap();
    assert_eq!(
        summary(&report),
        vec![
            (LossKind::TrueTypeText, 0, 5, Some("binary board".into())),
            (LossKind::RegionWithoutVertices, 0, 7, Some("Gerber X2 export".into())),
            (LossKind::RegionWithoutVertices, 1, 8, Some("Gerber X2 export".into())),
        ]
    );
    assert_eq!(
        report.objects[2].outcome,
        Outcome::FromSource { source: "Gerber X2 export".into(), replacement: Replacement::Outlines(vec![square(2_000_000)]) }
    );
    assert!(report.can_sign_off());
}

/// A multi-line text is not routed and reads in full, with its later properties, from the save.
#[test]
fn a_multi_line_text_is_read_in_full_from_the_ascii_save() {
    let records = records(BOARD);
    let rules = rules();
    let mut router = LossRouter::new(&rules, &[]);
    let note = &records[1];
    assert!(!router.add(note).unwrap());
    assert_eq!(note.text("TEXT").unwrap().as_deref(), Some("Fabrication notes\r\n2. Finish ENIG\r\n3. Board 1.6 mm"));
    assert_eq!(note.length("HEIGHT").unwrap().map(|height| height.to_nm()), Some(1_016_000));
    // The stroke text and the region with vertices are not routed either.
    assert!(!router.add(&records[3]).unwrap());
    assert!(!router.add(&records[6]).unwrap());
    assert_eq!(router.finish(), LossReport::default());
}

/// A source that lacks one object leaves only that object source lossy.
#[test]
fn an_object_missing_from_every_source_stays_source_lossy() {
    const PARTIAL: Stub = Stub { name: "Gerber X2 export", loss: LossKind::RegionWithoutVertices, ordinals: &[1] };
    let records = records(BOARD);
    let report = route(&records, &rules(), &[&BINARY, &PARTIAL]).unwrap();
    let lossy: Vec<_> = report.source_lossy().map(|object| (object.loss, object.ordinal, object.offset)).collect();
    assert_eq!(lossy, vec![(LossKind::RegionWithoutVertices, 0, 288)]);
    assert!(!report.can_sign_off());
}

/// The first source that holds an object supplies it.
#[test]
fn sources_are_asked_in_order() {
    const SECOND: Stub = Stub { name: "STEP export", loss: LossKind::TrueTypeText, ordinals: &[0] };
    let records = records(BOARD);
    let report = route(&records, &rules(), &[&SECOND, &BINARY]).unwrap();
    assert!(matches!(&report.objects[0].outcome, Outcome::FromSource { source, .. } if source == "STEP export"));
}

struct EmptyGeometry(Vec<Vec<Point>>);

impl ReplacementSource for EmptyGeometry {
    fn name(&self) -> &str {
        "empty geometry"
    }

    fn replace(&self, _object: &LostObject, _record: &Record) -> Option<Replacement> {
        Some(Replacement::Outlines(self.0.clone()))
    }
}

#[test]
fn empty_region_geometry_falls_through_to_the_next_source() {
    let records = records(b"|KIND=BoardRegion|STACK=Rigid\r\n");
    let report = route(&records, &rules(), &[&EmptyGeometry(vec![]), &GERBER]).unwrap();
    assert_eq!(
        report.objects[0].outcome,
        Outcome::FromSource { source: GERBER.name().into(), replacement: Replacement::Outlines(vec![square(1_000_000)]) }
    );
    assert!(report.can_sign_off());
}

#[test]
fn empty_region_geometry_alone_cannot_clear_a_loss() {
    let records = records(b"|KIND=BoardRegion|STACK=Rigid\r\n");
    for source in [EmptyGeometry(vec![]), EmptyGeometry(vec![vec![]])] {
        let report = route(&records, &rules(), &[&source]).unwrap();
        assert_eq!(report.objects[0].outcome, Outcome::SourceLossy);
        assert!(!report.can_sign_off());
    }
}

/// A malformed flag is reported with its record and property, not guessed.
#[test]
fn a_malformed_flag_is_reported() {
    let records = records(b"|KIND=Text|TRUETYPE=MAYBE|TEXT=x\r\n");
    let error = route(&records, &rules(), &[]).unwrap_err();
    assert_eq!(error.property, "TRUETYPE");
    assert_eq!(error.record_kind.as_deref(), Some("Text"));
    assert_eq!(error.problem, ValueProblem::UnknownWord { allowed: vec!["TRUE", "FALSE"] });
}

/// The report serialises with each object's status for an import report.
#[test]
fn the_loss_report_serialises_with_each_status() {
    let records = records(BOARD);
    let report = route(&records[..3], &rules(), &[]).unwrap();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::json!({
            "objects": [{
                "object": {"loss": "true_type_text", "ordinal": 0, "record_kind": "Text", "offset": 140, "line": 5},
                "outcome": {"status": "source_lossy"},
            }]
        })
    );
}
