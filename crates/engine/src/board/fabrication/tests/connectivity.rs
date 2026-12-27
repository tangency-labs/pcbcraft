//! Exported copper checked against the schematic nets (#1154). An original command-built
//! four-layer board joins one net only through plated vias and an inner zone fill, and routes a
//! second net across layers through vias. Its unmodified export matches; editing only the
//! exported files to open or short a net is caught; a missing copper layer and a non-plated hole
//! cut through a track are the controls.
use super::*;
use crate::board::{
    fabrication::review::connectivity::{CHECK_CONNECTIVITY, GapKind, PadRef, Report, Verdict},
    fill::REFILL_ZONES,
    update::INITIALIZE_BASELINE,
    zones::ADD_ZONE,
};
use base64::Engine as _;

const MM: i64 = 1_000_000;

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// One copper pad of the board: its placement and that placement's x, reference, number, centre
/// and net label.
struct BoardPad {
    footprint: String,
    placed_x: i64,
    reference: String,
    number: String,
    center: Point,
    net: String,
}

impl BoardPad {
    fn key(&self) -> PadRef {
        PadRef { reference: self.reference.clone(), pad: self.number.clone() }
    }
}

/// Every pad of the board with its Net Inspector label, empty for an unconnected pad.
fn pads(s: &Session) -> Vec<BoardPad> {
    view(s)
        .footprints()
        .flat_map(|footprint| {
            let (id, reference, placed_x) = (footprint.id.clone(), footprint.reference.to_string(), footprint.position.x_nm);
            footprint.pads.into_iter().map(move |pad| BoardPad {
                footprint: id.clone(),
                placed_x,
                reference: reference.clone(),
                number: pad.number.clone(),
                center: pad.center,
                net: pad.net.unwrap_or_default(),
            })
        })
        .collect()
}

/// The ACCEPTED pads, and the pads of the other net. Every resistor maps terminal 1 to pad 2, so
/// pad 2 of each is on ACCEPTED; terminal 2, on pad 1, is wired only on the resistors at x = 0 and
/// 8 mm, and left unconnected on the one at 16 mm.
fn nets(s: &Session) -> (Vec<BoardPad>, Vec<BoardPad>) {
    let (accepted, rest): (Vec<_>, Vec<_>) = pads(s).into_iter().partition(|pad| pad.number == "2");
    let other: Vec<_> = rest.into_iter().filter(|pad| pad.placed_x < 12 * MM).collect();
    assert_eq!((accepted.len(), other.len()), (3, 2), "three ACCEPTED pads and a two-pad second net");
    assert!(accepted.iter().all(|pad| pad.net == "ACCEPTED"), "pad 2 carries terminal 1");
    (accepted, other)
}

/// Three resistors on a four-layer board. Each ACCEPTED pad has a short top track to its own via
/// and nothing else: only an ACCEPTED zone on the first inner layer joins those vias. The second
/// net leaves its pads on top, crosses on the bottom between two vias and comes back up. The
/// third resistor's other terminal is unconnected.
fn four_layer_board() -> Session {
    let mut s = crate::board::ratsnest::tests::fixture();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[1],"terminal":"2"},"to":{"symbol":symbols[2],"terminal":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":4,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let outline = [at(-4 * MM, -4 * MM), at(22 * MM, -4 * MM), at(22 * MM, 8 * MM), at(-4 * MM, 8 * MM)];
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &outline, true);
    let [front, back] = copper_layers(&s)[..] else { panic!("two outer copper layers") };
    let (accepted, other) = nets(&s);
    for pad in &accepted {
        let via = at(pad.center.x_nm, pad.center.y_nm - 2 * MM);
        route(&mut s, front, &[pad.center, via]).unwrap();
        s.apply(crate::ADD_VIA, &json!({"at":via,"expected_revision":s.revision()})).unwrap();
    }
    let (a, b) = (other[0].center, other[1].center);
    let detour = [a, at(a.x_nm, a.y_nm + 2 * MM), at(b.x_nm, b.y_nm + 2 * MM), b];
    route_with_vias(&mut s, front, &detour, &[(1, back), (2, front)]).unwrap();
    let inner = view(&s)
        .setup()
        .unwrap()
        .layers()
        .iter()
        .find(|layer| layer.purpose == LayerPurpose::Copper && layer.side.is_none())
        .map(|layer| layer.id)
        .expect("an inner copper layer");
    let target = view(&s).net_class_target_for_copper(&format!("{}:{}", accepted[0].footprint, accepted[0].number)).unwrap().unwrap();
    let around = [at(-6 * MM, -6 * MM), at(24 * MM, -6 * MM), at(24 * MM, 10 * MM), at(-6 * MM, 10 * MM)];
    s.apply(ADD_ZONE, &json!({"target":target,"layer":inner,"points":around,"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    s
}

/// The board's files exactly as the export command returns them.
fn export(s: &Session) -> Vec<Output> {
    s.export_fabrication(&json!({})).unwrap()
}

/// The output frame the export wrote its coordinates in.
fn origin(s: &Session) -> Resolved {
    view(s).placement_origin().unwrap()
}

/// Pack edited files with a fresh manifest, as a fabricator would receive them, and check them.
fn check(s: &Session, files: &[Output]) -> Report {
    view(s).check_fabrication_connectivity(&zip(files).unwrap())
}

/// The one file whose header declares `function`, such as `Copper,L1,Top`.
fn plot<'a>(files: &'a mut [Output], function: &str) -> &'a mut Output {
    let header = format!("%TF.FileFunction,{function}*%");
    files.iter_mut().find(|file| file.contents.contains(&header)).unwrap_or_else(|| panic!("no {function} plot"))
}

/// The unmodified export connects exactly the schematic nets. The reader names every outer pad
/// from its `.P` attribute, and the inner zone and plated vias carry the ACCEPTED net.
#[test]
fn unmodified_four_layer_export_matches_the_schematic_nets() {
    let s = four_layer_board();
    let files = export(&s);
    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
    assert!(report.opens.is_empty() && report.shorts.is_empty() && report.missing_pads.is_empty() && report.incomplete.is_empty());
    assert_eq!(report.checked.copper_layers, [1, 2, 3, 4]);
    assert_eq!((report.checked.nets, report.checked.pads), (2, 6), "two nets and one unconnected terminal");
    assert_eq!((report.checked.plated_holes, report.checked.non_plated_holes), (5, 0), "three ACCEPTED vias and two crossing vias");

    let package = review::Package::read(&zip(&files).unwrap()).unwrap();
    let top = package.layers.iter().find(|layer| layer.copper == Some(1)).unwrap();
    let named: BTreeSet<_> = top.pads.iter().map(|pad| (pad.reference.as_str(), pad.pin.as_str())).collect();
    for pad in pads(&s) {
        assert!(named.contains(&(pad.reference.as_str(), pad.number.as_str())), "{} pad {} is named on top copper", pad.reference, pad.number);
    }
    assert!(package.layers.iter().filter(|layer| layer.copper != Some(1)).all(|layer| layer.pads.is_empty()), "SMD pads are only on top");

    // Without the inner pour the ACCEPTED pads are three separate pieces: the zone is evidence.
    let mut unpoured = files.clone();
    for inner in unpoured.iter_mut().filter(|file| file.contents.contains(",Inr*%")) {
        let mut kept = Vec::new();
        let mut in_region = false;
        for line in inner.contents.lines() {
            in_region |= line == "G36*";
            if !in_region {
                kept.push(line);
            }
            in_region &= line != "G37*";
        }
        inner.contents = kept.join("\n") + "\n";
    }
    let report = check(&s, &unpoured);
    assert_eq!(report.verdict, Verdict::Mismatch);
    assert_eq!(report.opens.len(), 1, "{report:#?}");
    assert_eq!(report.opens[0].net.net.as_deref(), Some("ACCEPTED"));
    assert_eq!(report.opens[0].fragments.len(), 3);
}

/// Removing one ACCEPTED via's hit from the plated drill file leaves its pad on top copper alone.
#[test]
fn a_removed_plated_via_hit_is_reported_as_an_open() {
    let s = four_layer_board();
    let (accepted, _) = nets(&s);
    let frame = origin(&s).frame();
    let via = frame.to_output(at(accepted[0].center.x_nm, accepted[0].center.y_nm - 2 * MM));
    let hit = format!("X{}Y{}", mm(via.x_nm, DRILL_COORDINATE_DECIMALS), mm(via.y_nm, DRILL_COORDINATE_DECIMALS));
    let mut files = export(&s);
    let drill = files.iter_mut().find(|file| file.name.ends_with("-PTH.drl")).unwrap();
    assert_eq!(drill.contents.lines().filter(|line| *line == hit).count(), 1, "{}", drill.contents);
    drill.contents = drill.contents.lines().filter(|line| *line != hit).map(|line| format!("{line}\n")).collect();

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Mismatch, "{report:#?}");
    assert!(report.shorts.is_empty() && report.missing_pads.is_empty());
    assert_eq!(report.checked.plated_holes, 4);
    let [open] = &report.opens[..] else { panic!("one open: {report:#?}") };
    assert_eq!(open.net.net.as_deref(), Some("ACCEPTED"));
    let mut rest: Vec<_> = accepted[1..].iter().map(BoardPad::key).collect();
    rest.sort();
    let mut expected = vec![vec![accepted[0].key()], rest];
    expected.sort();
    assert_eq!(open.fragments, expected);
}

/// A copper stroke added to the top plot between an ACCEPTED pad and the other net's pad of the
/// same resistor joins the two nets.
#[test]
fn an_added_copper_stroke_is_reported_as_a_short() {
    let s = four_layer_board();
    let (accepted, other) = nets(&s);
    let (a, b) =
        accepted.iter().find_map(|a| other.iter().find(|b| b.footprint == a.footprint).map(|b| (a, b))).expect("one resistor has a pad on each net");
    let frame = origin(&s).frame();
    let (from, to) = (frame.to_output(a.center), frame.to_output(b.center));
    let mut files = export(&s);
    let top = plot(&mut files, "Copper,L1,Top");
    assert_eq!(top.contents.matches("M02*").count(), 1);
    let stroke = format!("%ADD999C,0.25*%\nD999*\nX{}Y{}D02*\nX{}Y{}D01*\nM02*", from.x_nm, from.y_nm, to.x_nm, to.y_nm);
    top.contents = top.contents.replace("M02*", &stroke);

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Mismatch, "{report:#?}");
    assert!(report.opens.is_empty() && report.missing_pads.is_empty(), "{report:#?}");
    let [short] = &report.shorts[..] else { panic!("one short: {report:#?}") };
    assert_eq!(short.nets.len(), 2);
    assert_eq!(short.nets[0].net.net.as_deref(), Some("ACCEPTED"), "nets are listed in expected order");
    assert_eq!(short.nets[0].pads.len(), 3, "every ACCEPTED pad is on the shorted copper");
    assert_eq!(short.nets[1].pads.len(), 2, "so is the other net, through its vias");
    assert!(short.nets[1].pads.contains(&b.key()));
}

/// Control: without the first inner copper plot the check stops with incomplete evidence instead
/// of reporting the opens the missing layer would cause.
#[test]
fn a_missing_inner_copper_layer_is_incomplete_evidence() {
    let s = four_layer_board();
    let mut files = export(&s);
    let inner = plot(&mut files, "Copper,L2,Inr").name.clone();
    files.retain(|file| file.name != inner);

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
    assert!(report.opens.is_empty() && report.shorts.is_empty());
    let [gap] = &report.incomplete[..] else { panic!("one gap: {report:#?}") };
    assert_eq!(gap.kind, GapKind::MissingFile);
    assert!(gap.message.contains("L2"), "{}", gap.message);

    let mut undrilled = export(&s);
    undrilled.retain(|file| !file.name.ends_with("-PTH.drl"));
    let report = check(&s, &undrilled);
    assert_eq!(report.verdict, Verdict::Incomplete);
    assert!(report.incomplete.iter().any(|gap| gap.kind == GapKind::MissingFile && gap.message.contains("plated drill")), "{report:#?}");
}

/// Control: a non-plated hole added to the package, wider than an ACCEPTED pad's track and
/// drilled through its middle, removes the copper that joined the pad to its via.
#[test]
fn a_non_plated_hole_through_a_track_breaks_the_connection() {
    let s = four_layer_board();
    let (accepted, _) = nets(&s);
    let resolved = origin(&s);
    let cut = at(accepted[0].center.x_nm, accepted[0].center.y_nm - MM);
    let holes = BTreeMap::from([(DrillTool { diameter_nm: 800_000, finished: None }, vec![[cut; 2]])]);
    let mut files = export(&s);
    files.push(Output {
        name: "control-NPTH.drl".into(),
        contents: drill_file(resolved.frame(), &same_coordinates_id(resolved), DrillPlating::NonPlated, [1, 4], 4, holes),
    });

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Mismatch, "{report:#?}");
    assert_eq!(report.checked.non_plated_holes, 1);
    let [open] = &report.opens[..] else { panic!("one open: {report:#?}") };
    assert_eq!(open.net.net.as_deref(), Some("ACCEPTED"));
    assert!(open.fragments.contains(&vec![accepted[0].key()]), "{report:#?}");
    assert!(report.shorts.is_empty());
}

/// A schematic change the board has not accepted makes the evidence incomplete, while the files
/// themselves still compare cleanly with the accepted nets.
#[test]
fn a_pending_schematic_change_is_incomplete_evidence() {
    let mut s = four_layer_board();
    let files = export(&s);
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
    assert!(report.incomplete.iter().any(|gap| gap.kind == GapKind::OutOfSync), "{report:#?}");
    assert!(report.opens.is_empty() && report.shorts.is_empty());
}

/// The command takes the ZIP as base64 or the exported files, gives both the same reply, refuses
/// both or neither, and reports a ZIP it cannot read as incomplete. It edits nothing.
#[test]
fn check_command_accepts_a_zip_or_files_and_edits_nothing() {
    let mut s = four_layer_board();
    let files = export(&s);
    let before = (s.revision(), s.inspect());
    let package = base64::engine::general_purpose::STANDARD.encode(zip(&files).unwrap());
    let from_zip = s.execute(CHECK_CONNECTIVITY, &json!({"package":package})).unwrap();
    assert_eq!(from_zip["connectivity"]["verdict"], "match", "{from_zip:#}");
    assert_eq!(from_zip["revision"], before.0);
    let from_files = s.execute(CHECK_CONNECTIVITY, &json!({"files":files})).unwrap();
    assert_eq!(from_files, from_zip);
    assert_eq!(s.apply(CHECK_CONNECTIVITY, &json!({"files":files})).unwrap(), before.0);

    for params in [json!({}), json!({"package":package,"files":files})] {
        let error = s.execute(CHECK_CONNECTIVITY, &params).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(_)), "{error}");
    }
    let garbage = base64::engine::general_purpose::STANDARD.encode(b"not a zip");
    let unreadable = s.execute(CHECK_CONNECTIVITY, &json!({"package":garbage})).unwrap();
    assert_eq!(unreadable["connectivity"]["verdict"], "incomplete");
    assert_eq!(unreadable["connectivity"]["incomplete"][0]["kind"], "unreadable_package");
    assert_eq!((s.revision(), s.inspect()), before);
}

/// Two footprints carrying one reference cannot be told apart in the plots, so the check reports
/// the design out of sync instead of letting one footprint's pads stand in for the other's.
#[test]
fn a_reference_on_two_footprints_is_out_of_sync() {
    let mut s = four_layer_board();
    let files = export(&s);
    let mut project = (*s.snapshot().unwrap()).clone();
    let components = std::sync::Arc::make_mut(&mut project.components);
    let ids: Vec<u64> = components.keys().copied().collect();
    let reference = components[&ids[0]].reference.clone();
    components.get_mut(&ids[1]).unwrap().reference = reference.clone();
    s.open_snapshot(std::sync::Arc::new(project));

    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
    let duplicate = format!("{reference} names more than one footprint");
    assert!(report.incomplete.iter().any(|gap| gap.kind == GapKind::OutOfSync && gap.message.starts_with(&duplicate)), "{report:#?}");
}

/// A part that joins a net without a footprint on the board has no copper to check, so the
/// expected nets are reported out of sync rather than silently dropping its terminal.
#[test]
fn a_part_on_a_net_without_a_footprint_is_out_of_sync() {
    // Board setup refuses parts without footprints, so the part is added after the baseline.
    let mut s = crate::board::ratsnest::tests::fixture();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();
    s.apply(INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":30_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"1"},"to":{"symbol":symbols[3],"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();

    let gaps = view(&s).expected_connectivity().gaps;
    assert!(gaps.iter().any(|gap| gap.kind == GapKind::OutOfSync), "a part without a board footprint cannot pass: {gaps:#?}");
}

/// Without an accepted baseline the expected nets are unknown, but the placed references are
/// not, so pads the package names for them are not reported as foreign to the board.
#[test]
fn a_board_without_a_baseline_keeps_its_placed_references() {
    let mut s = crate::board::ratsnest::tests::fixture();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":s.revision()})).unwrap();

    let expected = view(&s).expected_connectivity();
    assert!(expected.groups.is_empty() && expected.pads.is_empty());
    assert!(expected.gaps.iter().any(|gap| gap.kind == GapKind::OutOfSync && gap.message.contains("baseline")), "{:#?}", expected.gaps);
    let placed: BTreeSet<String> = view(&s).footprints().map(|footprint| footprint.reference.to_string()).collect();
    assert!(!placed.is_empty());
    assert_eq!(expected.references, placed);
}

/// The shipped sensor-node example has a pour whose read-back trapezoids, with the rest of its
/// top copper, are more than one kernel union may take at once (#1885). Its unmodified export is
/// still checked on both copper layers and matches the schematic nets.
#[test]
fn the_sensor_node_example_export_matches_its_nets() {
    let mut s = crate::Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../../examples/sensor-node.pc")).unwrap().project);
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let report = check(&s, &export(&s));
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
    assert_eq!(report.checked.copper_layers, [1, 2]);
}

/// A blind via goes back through Manufacturing. An ACCEPTED via from Top to Inner 1 stands over the
/// other net's Bottom track: its drill joins the Top and Inner 1 copper it reaches, not that track,
/// so the export still matches the schematic nets.
#[test]
fn a_blind_via_over_another_nets_bottom_track_is_not_a_short() {
    let mut s = four_layer_board();
    let (accepted, other) = nets(&s);
    let target = view(&s).net_class_target_for_copper(&format!("{}:{}", accepted[0].footprint, accepted[0].number)).unwrap().unwrap();
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    let over = at((other[0].center.x_nm + other[1].center.x_nm) / 2, other[0].center.y_nm + 2 * MM);
    s.apply(crate::ADD_VIA, &json!({"at":over,"target":target,"span":{"start":stack[0],"end":stack[1]},"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let files = export(&s);
    assert!(files.iter().any(|file| file.name.ends_with("-PTH-L1-L2.drl")));
    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
    assert_eq!(report.checked.plated_holes, 6);
}

/// Each drill file the board needs must be in the package: a through drill file does not stand
/// in for a missing blind via file, nor a blind via file for a missing through drill file.
#[test]
fn a_missing_blind_or_through_drill_file_leaves_the_check_incomplete() {
    let mut s = four_layer_board();
    let (accepted, _) = nets(&s);
    let target = view(&s).net_class_target_for_copper(&format!("{}:{}", accepted[0].footprint, accepted[0].number)).unwrap().unwrap();
    let stack = crate::board::track::copper_stack(s.project().unwrap());
    let beside = at(accepted[0].center.x_nm, accepted[0].center.y_nm + 2 * MM);
    s.apply(crate::ADD_VIA, &json!({"at":beside,"target":target,"span":{"start":stack[0],"end":stack[1]},"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.execute(REFILL_ZONES, &json!({})).unwrap()["zone_fill"]["result"]["state"], "ready");
    let files = export(&s);
    for (dropped, message) in [("-PTH-L1-L2.drl", "from L1 to L2"), ("-PTH.drl", "no plated drill file.")] {
        let kept: Vec<_> = files.iter().filter(|file| !file.name.ends_with(dropped)).cloned().collect();
        assert_eq!(kept.len() + 1, files.len(), "{dropped}");
        let report = check(&s, &kept);
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
        assert!(report.incomplete.iter().any(|gap| gap.kind == GapKind::MissingFile && gap.message.contains(message)), "{report:#?}");
    }
    // A via file whose span ends beyond the board's copper layers cannot belong to this board.
    let mut beyond = files.clone();
    let span = beyond.iter_mut().find(|file| file.name.ends_with("-PTH-L1-L2.drl")).unwrap();
    assert!(span.contents.contains("Plated,1,2,Blind"));
    span.contents = span.contents.replace("Plated,1,2,Blind", "Plated,1,5,Blind");
    let report = check(&s, &beyond);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
    assert!(report.incomplete.iter().any(|gap| gap.kind == GapKind::OutOfSync && gap.message.contains("L1 to L5")), "{report:#?}");
}

/// Correctly routed panel copies repeat every pad name on separate copper, so the check calls a
/// panel of several copies unsupported instead of listing opens. One rotated copy has unique
/// names and is still compared.
#[test]
fn a_panel_of_several_copies_is_unsupported_rather_than_open() {
    let mut s = four_layer_board();
    let mut configuration = full_recipe(&s, "panel");
    configuration["panel"] = json!({"rows":1,"columns":2,"spacing_nm":2 * MM,"rotations":[0,90]});
    let files = s.export_fabrication(&json!({"configuration":configuration})).unwrap();
    let report = check(&s, &files);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:#?}");
    assert!(report.opens.is_empty() && report.shorts.is_empty() && report.missing_pads.is_empty(), "{report:#?}");
    let [gap] = &report.incomplete[..] else { panic!("one gap: {report:#?}") };
    assert_eq!(gap.kind, GapKind::UnsupportedPanel);
    assert!(gap.message.contains("panel of 2 board copies"), "{}", gap.message);
    let reply = s.execute(CHECK_CONNECTIVITY, &json!({"files":files})).unwrap();
    assert_eq!(reply["connectivity"]["incomplete"][0]["kind"], "unsupported_panel", "{reply:#}");

    // Blank lines before and between the copy comments of every file leave the panel recognized.
    let mut spaced = files.clone();
    for file in spaced.iter_mut().filter(|file| file.name.ends_with(".gbr") || file.name.ends_with(".drl")) {
        let contents = file.contents.replace("G04 Panel copy ", "\n  G04 Panel copy ").replace("; Panel copy ", "\n; Panel copy ");
        assert_eq!(contents.matches("\n\n").count() + usize::from(contents.starts_with('\n')), 2, "{}", file.name);
        file.contents = contents;
    }
    assert_eq!(check(&s, &spaced), report);
    assert_eq!(s.execute(CHECK_CONNECTIVITY, &json!({"files":spaced})).unwrap(), reply);

    configuration["panel"] = json!({"rows":1,"columns":1,"spacing_nm":0,"rotations":[90]});
    let report = check(&s, &s.export_fabrication(&json!({"configuration":configuration})).unwrap());
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
    assert_eq!((report.checked.nets, report.checked.pads, report.checked.plated_holes), (2, 6, 5));
}
