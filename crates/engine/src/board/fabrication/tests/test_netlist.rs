//! The test netlist inside a fabrication package, read back by the package reviewer's reader.
use super::*;
use crate::board::fabrication::{
    review::test_netlist::{Record, read},
    test_netlist::{SUFFIX, units},
};

/// Export the drill files and the test netlist, check that the package reviewer opens them
/// together, and return the netlist text with its records.
fn netlist(s: &Session) -> Result<(String, Vec<Record>), String> {
    let mut configuration = full_recipe(s, "kit");
    configuration["gerber_layers"] = json!([]);
    configuration["test_netlist"] = json!(true);
    let params = json!({"configuration": configuration});
    let files = s.export_fabrication(&params).map_err(|error| error.to_string())?;
    assert_eq!(files, s.export_fabrication(&params).unwrap(), "two exports of one revision are identical");
    let package = review::Package::read(s.export_fabrication_archive(&params).unwrap().bytes()).unwrap();
    assert!(package.layers.iter().all(|layer| layer.name.ends_with(".drl")), "the netlist is not a layer");
    let text = files.into_iter().find(|file| file.name == format!("kit{SUFFIX}")).unwrap().contents;
    let (records, _) = read(&text, &mut 100_000).unwrap();
    Ok((text, records))
}

/// A board point in file units, measured from the export's origin.
fn at(s: &Session, point: Point) -> [i64; 2] {
    let point = view(s).placement_origin().unwrap().frame().to_output(point);
    [units(point.x_nm), units(point.y_nm)]
}

/// Every plated pad, the unplated hole and the via of a turned bottom-side part get one record,
/// at the position the drill files use.
#[test]
fn holes_vias_and_unconnected_pads_get_one_record_each() {
    let hole = |x_nm, y_nm, diameter_nm| crate::board::definition::CircularNpth {
        center: Point { x_nm, y_nm },
        diameter_nm,
        machining: Vec::new(),
        finished_hole: None,
    };
    let s = drill_fixture(&[hole(5_000_000, 3_000_000, 3_200_000)]);
    let (text, records) = netlist(&s).unwrap();
    assert!(text.lines().all(|line| line.len() == 80) && text.ends_with(&format!("999{}\n", " ".repeat(77))));
    assert!(records.iter().all(|record| &*record.net == "N/C" && record.access == 0));
    let board = view(&s);
    let footprint = board.footprints().next().unwrap();
    let pads: Vec<_> = records.iter().filter(|record| !record.pin.is_empty()).collect();
    assert_eq!(pads.len(), footprint.pads.len());
    for (record, pad) in pads.iter().zip(&footprint.pads) {
        assert_eq!((record.reference.as_str(), &record.pin), ("R1", &pad.number));
        assert_eq!((record.hole, record.at), (Some((394, true)), at(&s, pad.center)));
        assert_eq!((record.size, record.rotation, record.covered), ([787, 0], 0, Some(0)));
    }
    let [via] = records.iter().filter(|record| record.reference == "VIA").collect::<Vec<_>>()[..] else { panic!("one via") };
    assert_eq!((via.hole, via.at, via.covered), (Some((118, true)), at(&s, board.vias()[0].at), Some(3)), "a via without a protection is covered");
    let [open] = records.iter().filter(|record| record.hole.is_some_and(|(_, plated)| !plated)).collect::<Vec<_>>()[..] else { panic!("one hole") };
    assert_eq!((open.hole, open.at, open.covered), (Some((1260, false)), at(&s, footprint.non_plated_holes[0].center), None));
    assert_eq!(records.len(), pads.len() + 2);
}

/// Surface pads carry their net, the side they are reached from, their size and the covered
/// side. A via takes the net of its copper, and copper joined to no net shares a made-up one.
#[test]
fn nets_follow_the_schematic_and_the_copper() {
    let mut s = routed_fixture();
    let pads: Vec<_> = view(&s).footprints().flat_map(|footprint| footprint.pads).collect();
    let first = pads.iter().find(|pad| pad.net.as_deref() == Some("ACCEPTED")).unwrap().center;
    let via = |s: &mut Session, at: Point| {
        s.apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    };
    let track = |s: &mut Session, from: Point, to: Point| {
        let layer = copper_layers(s)[0];
        s.apply(crate::ADD_TRACKS, &json!({"layer":layer,"width_nm":200_000,"points":[from,to],"expected_revision":s.revision()})).unwrap();
    };
    let moved = |at: Point, y_nm: i64| Point { x_nm: at.x_nm, y_nm: at.y_nm + y_nm };
    let joined = moved(first, 5_000_000);
    via(&mut s, joined);
    track(&mut s, first, joined);
    let [a, b, alone] = [(0, 20), (5, 20), (10, 20)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    for point in [a, b, alone] {
        via(&mut s, point);
    }
    track(&mut s, a, b);
    let (_, records) = netlist(&s).unwrap();
    let surface: Vec<_> = records.iter().filter(|record| record.hole.is_none()).collect();
    assert_eq!(surface.len(), pads.len());
    for pad in &pads {
        let record = surface.iter().find(|record| record.at == at(&s, pad.center)).unwrap();
        assert_eq!(&*record.net, pad.net.as_deref().unwrap_or("N/C"));
        assert_eq!((record.access, record.covered), (1, Some(2)));
        assert_eq!(record.size, [units(pad.size_nm.0), units(pad.size_nm.1)]);
    }
    let net = |point: Point| records.iter().find(|record| record.reference == "VIA" && record.at == at(&s, point)).unwrap().net.to_string();
    assert_eq!([net(joined), net(a), net(b), net(alone)], ["ACCEPTED", "NO_NET_1", "NO_NET_1", "N/C"]);
}

/// A net changed in the schematic refuses the file until Update PCB, without affecting the rest
/// of the package. A via on copper that joins two nets has no net to state and refuses it too,
/// while pads joined by a track keep their own nets, so the tester reports the short.
#[test]
fn a_netlist_that_could_approve_the_wrong_board_is_refused() {
    let mut s = routed_fixture();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":symbols[0],"terminal":"2"},"to":{"symbol":symbols[1],"terminal":"2"},"expected_revision":s.revision()}),
    )
    .unwrap();
    let error = netlist(&s).unwrap_err();
    assert!(error.contains("nets changed in the schematic") && error.contains("Update PCB"), "{error}");
    let mut configuration = full_recipe(&s, "kit");
    configuration["gerber_layers"] = json!([]);
    assert!(s.export_fabrication(&json!({"configuration": configuration})).is_ok());

    use crate::board::drc::short_tests::{Bridge, bridged_split};
    let (_, records) = netlist(&bridged_split(Bridge::Track)).unwrap();
    assert!(records.iter().map(|record| &record.net).collect::<std::collections::BTreeSet<_>>().len() > 1);
    let error = netlist(&bridged_split(Bridge::Vias)).unwrap_err();
    assert!(error.contains("joins two or more nets") && error.contains("Check design"), "{error}");
}

/// A package without a drill file for holes the netlist lists still opens, and says how many holes
/// of that plating could not be checked: with one drill file gone, and with all of them gone.
#[test]
fn holes_without_a_drill_file_are_reported() {
    let hole = crate::board::definition::CircularNpth {
        center: Point { x_nm: 5_000_000, y_nm: 3_000_000 },
        diameter_nm: 3_200_000,
        machining: Vec::new(),
        finished_hole: None,
    };
    let s = drill_fixture(&[hole]);
    let mut configuration = full_recipe(&s, "kit");
    configuration["test_netlist"] = json!(true);
    let files = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    let netlist = &files.iter().find(|file| file.name.ends_with(SUFFIX)).unwrap().contents;
    let holes = |code: &str| netlist.lines().filter(|line| line.starts_with(code)).count();
    let (plated, non_plated) = (holes("317"), holes("367"));
    assert!(plated > 0 && non_plated > 0, "{netlist}");
    let unverified = |keep: &dyn Fn(&Output) -> bool| {
        let files: Vec<_> = files.iter().filter(|file| keep(file)).cloned().collect();
        let package = review::Package::read(&zip_selection(&files, true).unwrap()).unwrap();
        package.findings.into_iter().filter(|finding| matches!(finding, review::Finding::UnverifiedNetlistHoles { .. })).collect::<Vec<_>>()
    };
    let missing = |plated: bool, holes: usize| review::Finding::UnverifiedNetlistHoles { plated, holes };
    assert_eq!(unverified(&|_| true), []);
    assert_eq!(unverified(&|file| !file.name.ends_with("-NPTH.drl")), [missing(false, non_plated)]);
    assert_eq!(unverified(&|file| !file.name.ends_with(".drl")), [missing(true, plated), missing(false, non_plated)]);
}

/// The reader refuses a package whose netlist lists a hole the drill file does not drill, and
/// one written for another origin.
#[test]
fn the_package_reviewer_checks_the_netlist_against_the_drill_files() {
    let s = drill_fixture(&[]);
    let mut configuration = full_recipe(&s, "kit");
    configuration["test_netlist"] = json!(true);
    let mut files = s.export_fabrication(&json!({"configuration": configuration})).unwrap();
    let open = |files: &[Output]| review::Package::read(&zip_selection(files, true).unwrap()).map(|package| package.layers.len());
    assert_eq!(open(&files).unwrap(), files.len() - 1);
    let index = files.iter().position(|file| file.name.ends_with(SUFFIX)).unwrap();
    let written = files[index].contents.clone();
    let via = written.lines().find(|line| line.contains("VIA")).unwrap();
    let moved = format!("{}X+000001{}", &via[..41], &via[49..]);
    files[index].contents = written.replace(via, &moved);
    assert!(open(&files).unwrap_err().contains("do not drill"));
    let frame = written.lines().find(|line| line.starts_with("C  SameCoordinates")).unwrap();
    files[index].contents = written.replace(frame, &format!("{:<80}", format!("C  SameCoordinates {}", uuid::Uuid::from_u128(7))));
    assert!(open(&files).unwrap_err().contains("coordinate frames differ"));
    files[index].contents = written.replace("UNITS CUST 0", "UNITS CUST 1");
    assert!(open(&files).unwrap_err().contains("0.0001 inch"));
}

/// The format cannot state a hole above 25.39 mm, so the file is refused, naming the hole.
#[test]
fn a_hole_the_format_cannot_state_is_refused() {
    let hole = |diameter_nm| crate::board::definition::CircularNpth {
        center: Point { x_nm: 0, y_nm: 30_000_000 },
        diameter_nm,
        machining: Vec::new(),
        finished_hole: None,
    };
    assert!(netlist(&drill_fixture(&[hole(25_000_000)])).is_ok());
    let error = netlist(&drill_fixture(&[hole(30_000_000)])).unwrap_err();
    assert!(error.contains("holes up to 25.39 mm") && error.contains("cut-out"), "{error}");
}

/// A zone on a net that no longer exists gets no copper, so the connections would be wrong.
/// Without any Gerber copper selected, the netlist refuses it by itself.
#[test]
fn a_zone_left_without_copper_is_refused() {
    let mut s = routed_fixture();
    let edge = [(-100, -100), (100, -100), (100, 100), (-100, 100)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    add_fabrication_drawing(&mut s, LayerPurpose::Outline, &edge, true);
    let front = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
    s.apply(crate::net_labels::ADD, &json!({"name":"GND","style":"global","x_nm":-50_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let label = s.project().unwrap().net_labels().iter().find(|label| label.name == "GND").unwrap().id;
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let anchor = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == "GND").unwrap()["anchor"].clone();
    let corners = [(-40, -40), (-35, -40), (-35, -35), (-40, -35)].map(|(x, y)| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000}));
    s.apply(
        crate::board::zones::ADD_ZONE,
        &json!({"target":{"kind":"derived","anchor":anchor},"layer":front,"points":corners,"options":crate::board::zones::Options::default(),
            "expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::net_labels::DELETE, &json!({"id":format!("net-label-{label}"),"expected_revision":s.revision()})).unwrap();
    s.execute(crate::board::fill::REFILL_ZONES, &json!({})).unwrap();
    let error = netlist(&s).unwrap_err();
    assert!(error.contains("A copper zone has no fill"), "{error}");
}
