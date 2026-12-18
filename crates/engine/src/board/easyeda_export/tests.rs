#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use crate::easyeda_import::import_standalone;

/// A routed two-layer board with one placed two-pad footprint, a track, a via and a rectangular outline.
const SOURCE: &str = concat!(
    r#"{"type":"DOCHEAD","ticket":1}||{"docType":"PCB","uuid":"0123456789abcdef"}|"#,
    "\n",
    r#"{"type":"META","ticket":2,"id":"META"}||{"title":"Round Trip"}|"#,
    "\n",
    r#"{"type":"COMPONENT","ticket":3,"id":"comp1"}||{"layerId":1,"x":50,"y":25,"angle":90,"locked":false}|"#,
    "\n",
    r#"{"type":"ATTR","ticket":4,"id":"a1"}||{"parentId":"comp1","layerId":3,"key":"Designator","value":"R1","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
    "\n",
    r#"{"type":"ATTR","ticket":5,"id":"a2"}||{"parentId":"comp1","layerId":3,"key":"Footprint","value":"fp1234567890abcdef","valueVisible":false,"fontFamily":"default","fontSize":40,"strokeWidth":4,"origin":"CENTER_MIDDLE","angle":0,"mirror":false}|"#,
    "\n",
    r#"{"type":"PAD_NET","ticket":6,"id":"[\"PAD_NET\",\"comp1\",\"1\",\"pad-a\"]"}||{"padNet":"SIG"}|"#,
    "\n",
    r#"{"type":"LINE","ticket":7,"id":"line-main"}||{"layerId":1,"netName":"SIG","startX":10,"startY":10,"endX":30,"endY":10,"width":10}|"#,
    "\n",
    r#"{"type":"VIA","ticket":8,"id":"via-main"}||{"netName":"SIG","ruleName":"","centerX":40,"centerY":25,"holeDiameter":12,"viaDiameter":24,"viaType":"NORMAL"}|"#,
    "\n",
    r#"{"type":"BOARD","ticket":9,"id":"BOARD"}||{"path":["R",0,50,100,50,0,0]}|"#,
    "\n",
    r#"{"type":"DOCHEAD","ticket":10}||{"docType":"FOOTPRINT","uuid":"fp1234567890abcdef"}|"#,
    "\n",
    r#"{"type":"PAD","ticket":11,"id":"pad-a"}||{"layerId":1,"num":"1","centerX":-20,"centerY":0,"padAngle":0,"defaultPad":{"padType":"RECT","width":40,"height":20},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
    "\n",
    r#"{"type":"PAD","ticket":12,"id":"pad-b"}||{"layerId":12,"num":"2","centerX":20,"centerY":0,"padAngle":0,"hole":{"holeType":"ROUND","width":12,"height":12},"defaultPad":{"padType":"ELLIPSE","width":30,"height":30},"specialPad":[],"padOffsetX":0,"padOffsetY":0,"relativeAngle":0,"plated":true,"padType":"NORMAL","unusedInnerLayers":[]}|"#,
    "\n",
);

/// Importing, exporting and importing again keeps the footprint, its placement, the copper and the nets.
#[test]
fn an_imported_board_round_trips_through_the_export() {
    let first = import_standalone("Round Trip", SOURCE).unwrap();
    let view = first.project.boards().next().unwrap();
    let export = view.easyeda_pro().unwrap();
    assert_eq!(export.file.name, "Round_Trip-Board.epru".replace("Board", &file_part_of(view.name())));
    assert_eq!(export.counts["components"], 1);
    assert_eq!(export.counts["footprints"], 1);
    assert_eq!(export.counts["tracks"], 1);
    assert_eq!(export.counts["vias"], 1);

    let second = import_standalone("Round Trip", &export.file.contents).unwrap();
    let again = second.project.boards().next().unwrap();
    let (a, b) = (first.project.boards().next().unwrap(), again);
    assert_eq!(a.tracks().len(), b.tracks().len());
    assert_eq!(a.vias().len(), b.vias().len());
    let (fa, fb) = (a.footprints().next().unwrap(), b.footprints().next().unwrap());
    assert_eq!(fa.reference, fb.reference);
    assert_eq!(fa.rotation, fb.rotation);
    assert_eq!(fa.pads.len(), fb.pads.len());
    assert!((fa.position.x_nm - fb.position.x_nm).abs() <= 3 && (fa.position.y_nm - fb.position.y_nm).abs() <= 3);
    assert_eq!(fa.pads.iter().map(|pad| pad.drill_nm).collect::<Vec<_>>(), fb.pads.iter().map(|pad| pad.drill_nm).collect::<Vec<_>>());
    assert_eq!(a.tracks()[0].width_nm, b.tracks()[0].width_nm);
    // The same board gives the same bytes.
    assert_eq!(export.file.contents, first.project.boards().next().unwrap().easyeda_pro().unwrap().file.contents);
}

/// The file name part of a board name, as the export writes it.
fn file_part_of(name: &str) -> String {
    crate::board::fabrication::file_part(name)
}
