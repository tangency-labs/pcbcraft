//! Keep the distributed editing demo self-contained and consistent with its walkthrough.

use std::{collections::BTreeSet, fs, path::Path, sync::Arc};

use pcbcraft_engine::{
    MOVE_SYMBOL, Project, Session,
    persistence::{decode_documents, decode_packed, encode_documents, encode_packed},
    schematic::GRID_NM,
};
use serde_json::json;

const ARCHIVE: &[u8] = include_bytes!("../../../examples/sensor-node.pc");

/// The distributed folder and archive contain the same self-contained, byte-stable documents.
#[test]
fn demo_folder_and_archive_migrate_to_the_same_documents() {
    let project = decode_packed(ARCHIVE).unwrap().project;
    let catalog = Session::default();
    let mut connectors = 0;
    for symbol in project.symbols().iter().filter(|symbol| project.reference(symbol) == "J2") {
        let current = catalog.libraries().latest_symbol("basic-components", &symbol.definition.id).unwrap();
        assert_eq!(symbol.definition.default_unit().graphics(), current.default_unit().graphics());
        assert_eq!(symbol.definition.default_unit().drawing.len(), 1, "demo connector contains internal strokes");
        assert_eq!(symbol.definition.pins(), current.pins());
        connectors += 1;
    }
    assert_eq!(connectors, 1);
    let documents = encode_documents(project.clone()).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sensor-node");
    let saved = documents.keys().map(|path| (path.clone(), fs::read(root.join(path)).unwrap())).collect();
    assert_eq!(documents, encode_documents(decode_documents(&saved).unwrap()).unwrap());
    assert_eq!(decode_packed(ARCHIVE).unwrap().documents, saved);
    let encoded = encode_packed(project).unwrap();
    assert_eq!(encode_documents(decode_packed(&encoded).unwrap().project).unwrap(), documents);
}

/// Check the intended branches and both directions of every pin/pad mapping, including after a move.
#[test]
fn demo_connectivity_and_mappings_survive_an_undoable_edit() {
    let project = decode_packed(ARCHIVE).unwrap().project;
    assert_eq!(project.symbols().len(), 48);
    assert!(project.wires().len() >= 30);
    let unused = project.electrical_connectivity().unconnected;
    assert_eq!(unused.len(), 24);
    assert!(unused.iter().all(|t| project.has_no_connect(*t)));
    let expected: BTreeSet<Vec<String>> = [
        vec!["R5.1", "U1.13"],
        vec!["R6.1", "U1.14"],
        vec!["U1.22", "U4.3"],
        vec!["U1.23", "U4.1"],
        vec!["J3.3", "U1.7"],
        vec!["J3.4", "U1.8"],
        vec!["J3.5", "U1.9"],
        vec!["J4.2", "U1.24"],
        vec!["J4.4", "U1.25"],
        vec!["J2.4", "R4.2", "U1.30", "U2.4"],
        vec!["J2.3", "R3.2", "U1.31", "U2.3"],
        vec![
            "C2.1", "C3.1", "C5.1", "C6.1", "C7.1", "J2.2", "J3.1", "J4.1", "PWR1.1", "PWR2.1", "PWR24.1", "PWR3.1", "PWR4.1", "R3.1", "R4.1",
            "U1.4", "U2.2", "U2.6", "U2.8", "U3.5",
        ],
        vec![
            "C1.2", "C2.2", "C3.2", "C4.2", "C5.2", "C6.2", "C7.2", "D1.2", "D2.2", "J1.6", "J2.1", "J3.2", "J4.3", "J4.5", "J4.9", "PWR10.1",
            "PWR11.1", "PWR12.1", "PWR13.1", "PWR14.1", "PWR15.1", "PWR16.1", "PWR17.1", "PWR18.1", "PWR19.1", "PWR20.1", "PWR21.1", "PWR22.1",
            "PWR23.1", "PWR25.1", "PWR5.1", "PWR6.1", "PWR7.1", "PWR8.1", "PWR9.1", "R1.2", "R2.2", "U1.5", "U2.1", "U2.5", "U2.7", "U3.2", "U4.2",
        ],
        vec!["C4.1", "J4.10", "U1.6"],
        vec!["C1.1", "J1.1", "U3.1", "U3.3", "U4.5"],
        vec!["J1.3", "U4.4"],
        vec!["J1.2", "U4.6"],
        vec!["J1.4", "R1.1"],
        vec!["J1.5", "R2.1"],
        vec!["D1.1", "R5.2"],
        vec!["D2.1", "R6.2"],
    ]
    .into_iter()
    .map(|net| net.into_iter().map(str::to_owned).collect())
    .collect();
    assert_eq!(named_nets(&project).unwrap(), expected);
    let mut pads = BTreeSet::new();
    for symbol in project.symbols() {
        if project.component(symbol).unwrap().metadata.attributes.exclude_from_board {
            continue;
        }
        for terminal in symbol.terminals() {
            let pad = project.pad_for_terminal(terminal).unwrap();
            assert_eq!(project.terminal_for_pad(pad), Some(terminal));
            assert!(pads.insert(pad.inspect().to_string()));
        }
    }
    assert_eq!(pads.len(), 108);

    let r1 = project.symbols().iter().find(|symbol| project.reference(symbol) == "R1").unwrap();
    let mut session = Session::default();
    session.open_snapshot(Arc::clone(&project));
    let params = json!({"symbol": r1.id(), "x_nm": r1.position.x_nm, "y_nm": r1.position.y_nm - 2 * GRID_NM,
        "expected_revision": session.revision()});
    session.apply(MOVE_SYMBOL, &params).unwrap();
    let moved = session.snapshot().unwrap();
    assert_ne!(encode_documents(moved.clone()).unwrap(), encode_documents(project.clone()).unwrap());
    assert_eq!(named_nets(&moved).unwrap(), expected);
    for terminal in r1.terminals() {
        assert_eq!(moved.pad_for_terminal(terminal), project.pad_for_terminal(terminal));
    }
    assert!(session.apply(MOVE_SYMBOL, &params).is_err());
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(project).unwrap());
    session.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), encode_documents(moved).unwrap());
}

/// Name nets independently of IDs and traversal order, rejecting unresolved terminals.
fn named_nets(project: &Project) -> Option<BTreeSet<Vec<String>>> {
    project
        .electrical_connectivity()
        .nets
        .iter()
        .map(|net| {
            let mut pins = net
                .iter()
                .map(|terminal| Some(format!("{}.{}", project.reference(project.terminal_symbol(*terminal)?), terminal.number())))
                .collect::<Option<Vec<_>>>()?;
            pins.sort();
            Some(pins)
        })
        .collect()
}

/// The MCU/sensor pin maps and dimensions remain pinned offline, including LED polarity.
#[test]
fn sensor_packages_preserve_manufacturer_pin_numbers_and_original_lands() {
    let project = decode_packed(ARCHIVE).unwrap().project;
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    for (r, definition, count) in [
        ("U1", "lqfp-32-7x7-st", 32),
        ("U2", "bme280", 8),
        ("U3", "sot-23-5-ti-dbv0005a", 5),
        ("U4", "sot23-6", 6),
        ("J1", "usb4105", 16),
        ("J2", "sm04b-srss-tb", 6),
        ("J3", "header-1x05-254", 5),
        ("J4", "mini-swd", 10),
    ] {
        let f = board.footprints().find(|f| f.reference == r).unwrap();
        assert_eq!(f.definition, definition);
        assert_eq!(f.pads.len(), count);
        assert!(f.pads.iter().all(|p| p.copper.is_some()));
        assert!(!f.graphics.is_empty());
    }
    for symbol in project.symbols() {
        for terminal in symbol.terminals() {
            if project.component(symbol).unwrap().metadata.attributes.exclude_from_board {
                continue;
            }
            let expected = if project.reference(symbol) == "J1" {
                ["A4", "A6", "A7", "A5", "B5", "A1", "A8", "B8"][terminal.number().parse::<usize>().unwrap() - 1]
            } else if project.reference(symbol).starts_with('D') {
                if terminal.number() == "1" { "2" } else { "1" }
            } else {
                terminal.number()
            };
            assert_eq!(project.pad_for_terminal(terminal).unwrap().inspect()["pad"], expected);
        }
    }
    let swd = board.footprints().find(|f| f.reference == "J4").unwrap();
    for (i, net) in ["+3V3", "SWDIO", "GND", "SWCLK", "GND", "", "", "", "GND", "NRST"].into_iter().enumerate() {
        let pad = swd.pads.iter().find(|p| p.number == (i + 1).to_string()).unwrap();
        assert_eq!(pad.net.as_deref().unwrap_or_default(), net);
        assert_eq!(pad.center.x_nm, 2_460_000 + (i / 2) as i64 * 1_270_000);
        assert_eq!(pad.center.y_nm, if i % 2 == 0 { -7_200_000 } else { -11_800_000 });
    }
    let qwiic = board.footprints().find(|f| f.reference == "J2").unwrap();
    for (i, net) in ["GND", "+3V3", "SDA", "SCL"].into_iter().enumerate() {
        let pad = qwiic.pads.iter().find(|p| p.number == (i + 1).to_string()).unwrap();
        assert_eq!(pad.net.as_deref(), Some(net));
        assert_eq!(pad.center.y_nm, -8_000_000 + i as i64 * 1_000_000);
        assert!(!pad.through_hole);
    }
    for tab in ["MP1", "MP2"] {
        assert!(qwiic.pads.iter().find(|p| p.number == tab).unwrap().net.is_none());
    }
    // Both plug orientations must reach the same signal and supply terminals.
    let usb = board.footprints().find(|f| f.reference == "J1").unwrap();
    for (pin, lands) in
        [("1", "A4 A9"), ("2", "A6 B6"), ("3", "A7 B7"), ("4", "A5"), ("5", "B5"), ("6", "A1 A12 S1 S2 S3 S4"), ("7", "A8"), ("8", "B8")]
    {
        for land in lands.split_whitespace() {
            let pad = pcbcraft_engine::board::Pad::parse(&usb.id, land).unwrap().on_board(project.board_target().unwrap().board);
            assert_eq!(project.terminal_for_pad(pad).unwrap().number(), pin, "J1.{land}");
        }
    }
    let mcu = board.footprints().find(|f| f.reference == "U1").unwrap();
    let p = |n: &str| mcu.pads.iter().find(|p| p.number == n).unwrap().center;
    assert_eq!(p("24").x_nm - p("1").x_nm, 8_600_000);
    assert_eq!(p("2").y_nm - p("1").y_nm, 800_000);
    let sensor = board.footprints().find(|f| f.reference == "U2").unwrap();
    let p = |n: &str| sensor.pads.iter().find(|p| p.number == n).unwrap().center;
    assert_eq!(p("1").x_nm - p("8").x_nm, 2_050_000);
    assert_eq!(p("2").y_nm - p("1").y_nm, 650_000);
}

/// The demo is fully routed on both copper layers with valid via fanouts and a closed outline.
/// Checking the saved example must report zero findings and no pending board update
/// without changing bytes or undo state.
#[test]
fn complete_demo_has_no_unrouted_or_design_rule_findings() {
    let project = decode_packed(ARCHIVE).unwrap().project;
    let target = project.board_target().unwrap();
    let board = project.boards().find(|board| board.target == target).unwrap();
    assert!(board.tracks().len() > 50);
    assert!(board.vias().len() > 4);
    assert_eq!(board.tracks().iter().map(|track| track.layer).collect::<BTreeSet<_>>().len(), 2);
    // Zone fills are derived when opening the board and are absent from the archive.
    let mut session = Session::default();
    session.open_snapshot(project);
    session.apply("pcb.refill_zones", &json!({})).unwrap();
    let project = session.snapshot().unwrap();
    let view = project.board_view(target).unwrap();
    let fill = view.filled_zones().unwrap().unwrap();
    assert_eq!(fill.zones.len(), 2);
    // Sample the clear stretch below the USB connector, either side of the 0.3 mm edge clearance.
    for zone in &fill.zones {
        let copper_at = |x| zone.islands.iter().any(|island| island.region.contains([x, 8_000_000]).unwrap() == Some(true));
        assert!(copper_at(20_600_000), "ground pour stops short on {}", zone.layer);
        assert!(!copper_at(20_800_000), "ground pour enters edge clearance on {}", zone.layer);
    }
    let ratsnest = view.ratsnest().unwrap();
    assert_eq!(ratsnest.terminal_count, 84);
    assert!(ratsnest.missing.is_empty());
    assert!(ratsnest.lines.is_empty());
    let before = encode_documents(project.clone()).unwrap();
    let revision = session.revision();
    let report = session.check_design(&json!({"board":target.board})).unwrap();
    assert_eq!(report["total"], 0, "{report}");
    let (_, findings) = session.export_board_netlist(&json!({"board":target.board})).unwrap();
    assert!(findings.is_empty(), "{findings:?}");
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A wire must leave each capacitor along its lead for at least two grid steps before bending.
#[test]
fn capacitor_contacts_have_straight_wire_clearance() {
    use pcbcraft_engine::schematic::WireEndpoint;
    let project = decode_packed(ARCHIVE).unwrap().project;
    for symbol in project.symbols().iter().filter(|s| project.reference(s).starts_with('C')) {
        for terminal in symbol.terminals() {
            let pin = project.terminal_position(terminal).unwrap();
            let outward = (pin.x_nm - symbol.position.x_nm, pin.y_nm - symbol.position.y_nm);
            let wires: Vec<_> = project.wires().iter().filter(|w| w.endpoints().contains(&WireEndpoint::Terminal(terminal))).collect();
            assert!(!wires.is_empty());
            for wire in wires {
                let mut path = project.wire_path(wire);
                if wire.endpoints()[1] == WireEndpoint::Terminal(terminal) {
                    path.reverse();
                }
                let step = (path[1].x_nm - pin.x_nm, path[1].y_nm - pin.y_nm);
                assert_eq!(
                    step.0 * outward.1 - step.1 * outward.0,
                    0,
                    "{} pin {} bends at its contact",
                    project.reference(symbol),
                    terminal.number()
                );
                assert!(step.0 * outward.0 + step.1 * outward.1 > 0);
                assert!(step.0.abs() + step.1.abs() >= 2 * GRID_NM);
            }
        }
    }
}

/// Keep the complete printed strokes inside the straight section of the rounded 42 × 28 mm board.
#[test]
fn header_references_clear_the_board_edge() {
    let project = decode_packed(ARCHIVE).unwrap().project;
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    for reference in ["J3", "J4"] {
        let footprint = board.footprints().find(|f| f.reference == reference).unwrap();
        let paths = footprint.graphics.iter().filter(|g| g.reference);
        let mut printed = false;
        for path in paths {
            let radius = (path.stroke_nm.unwrap() + 1) / 2;
            for point in &path.points {
                printed = true;
                assert!(point.x_nm.abs() + radius <= 19_000_000 && point.y_nm.abs() + radius <= 12_000_000, "{reference} touches the edge margin");
            }
        }
        assert!(printed, "missing {reference} silkscreen");
    }
}
