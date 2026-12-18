use std::fmt::Write as _;
use std::time::Instant;

use super::*;

// Deliberately synthetic: three passive components and two nets on an invented grid.
// The part records are not sorted by designator, and an inert record consumes an index.
const SHEET: &str = "\
|HEADER=Synthetic reader fixture\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|DISPLAYMODE=0|ISMIRRORED=F|ORIENTATION=1|COMPONENTKIND=0\n\
|RECORD=41|TEXT=fixture annotation\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|ISMIRRORED=FALSE|ORIENTATION=2\n\
|RECORD=34|OWNERINDEX=0|TEXT=R8\n\
|RECORD=34|OWNERINDEX=3|TEXT=R2\n\
|RECORD=34|OWNERINDEX=1|TEXT=C7\n\
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=-3|LOCATION.Y=8|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4\n\
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=19|LOCATION.Y=12|PINLENGTH=5|PINCONGLOMERATE=2|ELECTRICAL=4\n\
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=20|LOCATION.Y=3|PINLENGTH=7|PINCONGLOMERATE=1|ELECTRICAL=4\n\
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=-3|LOCATION.Y=40|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4\n\
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=22|LOCATION.Y=40|PINLENGTH=6|PINCONGLOMERATE=2|ELECTRICAL=4\n\
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=16|LOCATION.Y=35|PINLENGTH=5|PINCONGLOMERATE=1|ELECTRICAL=4\n\
|RECORD=27|LOCATIONCOUNT=3|X1=2|Y1=8|X2=14|Y2=8|X3=14|Y3=12\n\
|RECORD=27|LOCATIONCOUNT=3|X1=14|Y1=8|X2=20|Y2=8|X3=20|Y3=10\n\
|RECORD=29|LOCATION.X=14|LOCATION.Y=8\n\
|RECORD=17|LOCATION.X=20|LOCATION.Y=8|TEXT=GND\n\
|RECORD=27|LOCATIONCOUNT=2|X1=2|Y1=40|X2=9|Y2=40\n\
|RECORD=27|LOCATIONCOUNT=2|X1=9|Y1=40|X2=16|Y2=40\n\
|RECORD=210|LOCATION.X=6|LOCATION.Y=40\n";

fn terminal(designator: &str, number: &str) -> PinRef {
    PinRef { designator: designator.into(), number: number.into() }
}

fn expected() -> NetMembership {
    BTreeMap::from([
        ("GND".into(), vec![terminal("C7", "2"), terminal("R2", "2"), terminal("R8", "2")]),
        ("NetC7_1".into(), vec![terminal("C7", "1"), terminal("R2", "1"), terminal("R8", "1")]),
    ])
}

/// Assert the entire map so unintended joins, missing pins, and extra nets all fail.
#[test]
fn reads_complete_membership_from_pin_ends_and_vertex_joins() -> Result<(), NetReadError> {
    let crlf = SHEET.replace('\n', "\r\n");
    assert_eq!(read_schematic_nets(crlf.as_bytes())?, expected());
    Ok(())
}

/// Removing the marker restores the automatic name without changing any pin attachment.
#[test]
fn names_an_unmarked_net_after_the_first_designator() -> Result<(), NetReadError> {
    let unmarked = SHEET.replace("|RECORD=17|LOCATION.X=20|LOCATION.Y=8|TEXT=GND\n", "");
    let mut expected = expected();
    let pins = expected.remove("GND").unwrap_or_default();
    expected.insert("NetC7_2".into(), pins);
    assert_eq!(read_schematic_nets(unmarked.as_bytes())?, expected);
    Ok(())
}

/// Refuse a T at a bend rather than deciding what an unsupported unmarked join means.
#[test]
fn rejects_an_unmarked_end_at_a_bend() {
    let unmarked = SHEET.replace("|RECORD=29|LOCATION.X=14|LOCATION.Y=8\n", "");
    assert!(matches!(
        read_schematic_nets(unmarked.as_bytes()),
        Err(NetReadError::Sheet { reason: "shared non-endpoint vertex requires a junction", .. })
    ));
}

/// Two bends meeting at a listed vertex are ambiguous unless that vertex has a junction.
#[test]
fn rejects_touching_bends_without_a_junction() -> Result<(), NetReadError> {
    let wires = [(2, vec![(1, 4), (4, 4), (4, 7)]), (3, vec![(4, 1), (4, 4), (7, 4)])];
    assert!(matches!(
        wire_groups(&wires, &BTreeMap::new()),
        Err(NetReadError::Sheet { line: 2, reason: "shared non-endpoint vertex requires a junction" })
    ));

    let (_, mut groups) = wire_groups(&wires, &BTreeMap::from([((4, 4), 4)]))?;
    assert_eq!(groups.root(0), groups.root(1));
    Ok(())
}

/// The end used for connectivity is not the body coordinate; overflow also fails closed.
#[test]
fn rejects_detached_or_out_of_range_pin_ends() {
    let detached = SHEET.replacen("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=2|LOCATION.Y=8", 1);
    assert!(matches!(read_schematic_nets(detached.as_bytes()), Err(NetReadError::Sheet { reason: "terminal is not on a wire vertex", .. })));
    let overflow = SHEET.replacen("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=9223372036854775807|LOCATION.Y=8", 1);
    assert!(matches!(read_schematic_nets(overflow.as_bytes()), Err(NetReadError::Sheet { reason: "pin electrical end is out of range", .. })));
}

/// An ignored record still consumes its owner index but cannot act as a component.
#[test]
fn rejects_owners_that_are_not_components() {
    let invalid = SHEET.replacen("OWNERINDEX=3|TEXT=R2", "OWNERINDEX=2|TEXT=R2", 1);
    assert!(matches!(
        read_schematic_nets(invalid.as_bytes()),
        Err(NetReadError::Sheet { reason: "designator is duplicated or does not belong to a component", .. })
    ));
}

/// Unsplit intersections with a listed vertex are outside the supported connection model.
#[test]
fn rejects_a_vertex_in_the_middle_of_a_segment() {
    let unsplit = SHEET
        .replace("|RECORD=27|LOCATIONCOUNT=3|X1=2|Y1=8|X2=14|Y2=8|X3=14|Y3=12\n", "|RECORD=27|LOCATIONCOUNT=3|X1=2|Y1=8|X2=17|Y2=8|X3=17|Y3=12\n");
    assert!(matches!(
        read_schematic_nets(unsplit.as_bytes()),
        Err(NetReadError::Sheet { reason: "wire vertex touches the interior of an unsplit segment", .. })
    ));
}

/// Crossing segments without a listed intersection do not merge into one net.
#[test]
fn keeps_unmarked_interior_crossings_separate() -> Result<(), NetReadError> {
    let crossing = SHEET
        .replace("|RECORD=27|LOCATIONCOUNT=2|X1=2|Y1=40|X2=9|Y2=40\n", "")
        .replace(
            "|RECORD=27|LOCATIONCOUNT=2|X1=9|Y1=40|X2=16|Y2=40\n",
            "\
|RECORD=27|LOCATIONCOUNT=4|X1=2|Y1=40|X2=7|Y2=40|X3=7|Y3=3|X4=8|Y4=3\n\
|RECORD=27|LOCATIONCOUNT=3|X1=8|Y1=3|X2=16|Y2=3|X3=16|Y3=40\n",
        )
        .replace(
            "OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=22|LOCATION.Y=40",
            "OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=14|LOCATION.Y=3",
        );
    assert_eq!(read_schematic_nets(crossing.as_bytes())?, expected());
    Ok(())
}

/// An out-of-scope net label cannot disappear silently and leave a falsely named net.
#[test]
fn rejects_an_unsupported_connectivity_record() {
    let unknown = format!("{SHEET}|RECORD=25|LOCATION.X=5|LOCATION.Y=8|TEXT=signal\n");
    assert!(matches!(read_schematic_nets(unknown.as_bytes()), Err(NetReadError::Sheet { reason: "unsupported or missing record kind", .. })));
}

/// A repeated power name on a different wire group is not an implicit connection in this slice.
#[test]
fn rejects_reused_net_names_on_disconnected_groups() {
    let duplicate = format!("{SHEET}|RECORD=17|LOCATION.X=9|LOCATION.Y=40|TEXT=GND\n");
    assert!(matches!(
        read_schematic_nets(duplicate.as_bytes()),
        Err(NetReadError::Sheet { reason: "disconnected wire groups have the same net name", .. })
    ));
}

/// Names that differ only by case on disconnected groups are refused, whether marked or automatic.
#[test]
fn rejects_net_names_that_differ_only_by_case() {
    const CASE: &str = "disconnected wire groups have net names that differ only by case";
    let marked = format!("{SHEET}|RECORD=17|LOCATION.X=9|LOCATION.Y=40|TEXT=gnd\n");
    assert!(matches!(read_schematic_nets(marked.as_bytes()), Err(NetReadError::Sheet { reason: CASE, .. })));
    let automatic = SHEET.replace("TEXT=GND", "TEXT=NETC7_1");
    assert!(matches!(read_schematic_nets(automatic.as_bytes()), Err(NetReadError::Sheet { reason: CASE, .. })));
}

/// One separate staircase wire per entry, of that many vertices, with a one-pin part at each end.
/// Wire `i` is net `NetA<i>_1`. Inert annotation records follow, so the record limit can be reached on its own.
fn staircase_sheet(wires: &[usize], inert: usize) -> String {
    let mut sheet = String::from("|HEADER=Synthetic limit fixture\n");
    let mut base = 0i64;
    for (wire, &vertices) in wires.iter().enumerate() {
        let part = wire * 7;
        let (mut x, mut y) = (0, base);
        let mut points = format!("|RECORD=27|LOCATIONCOUNT={vertices}|X1=0|Y1={base}");
        for index in 2..=vertices {
            if index % 2 == 0 {
                x += 1;
            } else {
                y += 1;
            }
            write!(points, "|X{index}={x}|Y{index}={y}").unwrap();
        }
        let next = part + 1;
        writeln!(sheet, "|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1").unwrap();
        writeln!(sheet, "|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1").unwrap();
        writeln!(sheet, "|RECORD=34|OWNERINDEX={part}|TEXT=A{wire}").unwrap();
        writeln!(sheet, "|RECORD=34|OWNERINDEX={next}|TEXT=B{wire}").unwrap();
        writeln!(
            sheet,
            "|RECORD=2|OWNERINDEX={part}|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=-1|LOCATION.Y={base}|PINLENGTH=1|PINCONGLOMERATE=0|ELECTRICAL=4"
        )
        .unwrap();
        let end = x + 1;
        writeln!(
            sheet,
            "|RECORD=2|OWNERINDEX={next}|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X={end}|LOCATION.Y={y}|PINLENGTH=1|PINCONGLOMERATE=2|ELECTRICAL=4"
        )
        .unwrap();
        writeln!(sheet, "{points}").unwrap();
        base = y + 2;
    }
    for _ in 0..inert {
        sheet.push_str("|RECORD=41|TEXT=inert\n");
    }
    sheet
}

/// Each wire of a staircase sheet is its own two-pin net.
fn assert_staircase_nets(membership: &NetMembership, wires: usize) {
    assert_eq!(membership.len(), wires);
    for wire in [0, wires - 1] {
        assert_eq!(membership[&format!("NetA{wire}_1")], [terminal(&format!("A{wire}"), "1"), terminal(&format!("B{wire}"), "1")]);
    }
}

/// The per-wire vertex count is accepted from 2 through 4,096 and refused just outside that range.
#[test]
fn accepts_wire_vertex_counts_up_to_the_per_wire_limit() -> Result<(), NetReadError> {
    const COUNT: &str = "wire vertex count is outside the reader limits";
    assert_staircase_nets(&read_schematic_nets(staircase_sheet(&[2, MAX_WIRE_VERTICES], 0).as_bytes())?, 2);
    let over = staircase_sheet(&[MAX_WIRE_VERTICES + 1], 0);
    assert!(matches!(read_schematic_nets(over.as_bytes()), Err(NetReadError::Sheet { reason: COUNT, .. })));
    let single = SHEET.replace("LOCATIONCOUNT=2|X1=2|Y1=40|X2=9|Y2=40", "LOCATIONCOUNT=1|X1=2|Y1=40");
    assert!(matches!(read_schematic_nets(single.as_bytes()), Err(NetReadError::Sheet { reason: COUNT, .. })));
    Ok(())
}

/// Sheets exactly at the sheet-wide vertex and record limits are read; one more vertex or record is refused.
/// Also prints the read time at one eighth of each limit and at the limit, for release-profile measurement.
#[test]
fn reads_sheets_at_the_documented_limits() -> Result<(), NetReadError> {
    let timed = |label: &str, wires: &[usize], inert: usize| {
        let sheet = staircase_sheet(wires, inert);
        let start = Instant::now();
        let result = read_schematic_nets(sheet.as_bytes());
        let records = wires.len() * 7 + inert;
        let vertices: usize = wires.iter().sum();
        println!("schematic_nets limit timing: {label}: {records} records, {vertices} wire vertices, {} bytes, {:?}", sheet.len(), start.elapsed());
        result
    };
    // 200,000 vertices: 50 wires of 4,000. One eighth: 50 wires of 500.
    assert_staircase_nets(&timed("vertices 1/8", &[500; 50], 0)?, 50);
    assert_staircase_nets(&timed("vertices at limit", &[4_000; 50], 0)?, 50);
    let mut over = vec![4_000; 50];
    over[49] += 1;
    assert!(matches!(
        timed("vertices over limit", over.as_slice(), 0),
        Err(NetReadError::Sheet { reason: "wire vertex count is outside the reader limits", .. })
    ));
    // 100,000 data records: 14,285 two-vertex wires of 7 records each, plus 5 inert records. One eighth: 1,785 wires + 5.
    assert_staircase_nets(&timed("records 1/8", &[2; 1_785], 5)?, 1_785);
    assert_staircase_nets(&timed("records at limit", &[2; 14_285], 5)?, 14_285);
    assert!(matches!(timed("records over limit", &[2; 14_285], 6), Err(NetReadError::Sheet { reason: "data record limit exceeded", .. })));
    Ok(())
}

/// A pin needs a wire endpoint even at a junctioned bend, whereas a power marker accepts any vertex.
#[test]
fn requires_a_wire_endpoint_for_pin_attachment() -> Result<(), NetReadError> {
    const ATTACHMENT: &str = "terminal lacks a supported, unambiguous wire attachment";
    let bare_bend = SHEET.replacen("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=15|LOCATION.Y=8", 1);
    assert!(matches!(read_schematic_nets(bare_bend.as_bytes()), Err(NetReadError::Sheet { reason: ATTACHMENT, .. })));

    // At (14, 8), the first touching wire is a bend and the second is an endpoint at a junction.
    let bend_with_end = SHEET.replacen("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=9|LOCATION.Y=8", 1);
    assert_eq!(read_schematic_nets(bend_with_end.as_bytes())?, expected());

    let wires = [(2, vec![(1, 4), (4, 4), (4, 7)]), (3, vec![(4, 1), (4, 4), (7, 4)])];
    let (contacts, mut groups) = wire_groups(&wires, &BTreeMap::from([((4, 4), 4)]))?;
    assert!(matches!(terminal_group(&contacts, &mut groups, (4, 4), 5, true), Err(NetReadError::Sheet { line: 5, reason: ATTACHMENT })));
    assert_eq!(terminal_group(&contacts, &mut groups, (4, 4), 6, false)?, groups.root(0));
    Ok(())
}

/// One part with many pins, power markers, and two-vertex wires all meeting at `(0, 0)`.
fn shared_point_sheet(pins: usize, power_markers: usize, wires: usize) -> String {
    let mut sheet = String::from(
        "|HEADER=Synthetic shared-point limit fixture\n\
         |RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n\
         |RECORD=34|OWNERINDEX=0|TEXT=U1\n",
    );
    for pin in 1..=pins {
        let _ = writeln!(
            sheet,
            "|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR={pin:05}|LOCATION.X=-1|LOCATION.Y=0|PINLENGTH=1|PINCONGLOMERATE=0|ELECTRICAL=4"
        );
    }
    for _ in 0..power_markers {
        sheet.push_str("|RECORD=17|LOCATION.X=0|LOCATION.Y=0|TEXT=BUS\n");
    }
    for _ in 0..wires {
        sheet.push_str("|RECORD=27|LOCATIONCOUNT=2|X1=0|Y1=0|X2=10|Y2=0\n");
    }
    sheet
}

/// Many terminals and many wires on one shared point stay bounded up to the 100,000-record limit.
#[test]
fn reads_shared_point_terminals_and_wires_at_the_documented_limits() -> Result<(), NetReadError> {
    let timed = |label: &str, pins: usize, power_markers: usize, wires: usize| -> Result<NetMembership, NetReadError> {
        let sheet = shared_point_sheet(pins, power_markers, wires);
        let start = Instant::now();
        let membership = read_schematic_nets(sheet.as_bytes())?;
        let records = 2 + pins + power_markers + wires;
        let vertices = wires * 2;
        println!("schematic_nets limit timing: {label}: {records} records, {vertices} wire vertices, {} bytes, {:?}", sheet.len(), start.elapsed());
        Ok(membership)
    };
    let assert_bus = |membership: &NetMembership, pins: usize| {
        let expected_pins: Vec<_> = (1..=pins).map(|pin| terminal("U1", &format!("{pin:05}"))).collect();
        assert_eq!(*membership, BTreeMap::from([("BUS".into(), expected_pins)]));
    };
    // 1/8 scale: 12,502 data records. At limit: 2 + 40,000 pins + 10,000 power markers + 49,998 wires = 100,000 records.
    assert_bus(&timed("shared point 1/8", 5_000, 1_250, 6_250)?, 5_000);
    assert_bus(&timed("shared point at limit", 40_000, 10_000, 49_998)?, 40_000);
    Ok(())
}

/// A wire count does not allocate unbounded memory, even when supplied by a valid integer.
#[test]
fn checks_wire_count_before_allocating_vertices() {
    let huge = SHEET.replacen("LOCATIONCOUNT=3", "LOCATIONCOUNT=9223372036854775807", 1);
    assert!(matches!(
        read_schematic_nets(huge.as_bytes()),
        Err(NetReadError::Sheet { reason: "wire vertex count is outside the reader limits", .. })
    ));
}

/// Fractional coordinates and pin lengths fail closed instead of snapping onto an integer grid.
#[test]
fn rejects_fractional_coordinates_and_pin_lengths() {
    const FRAC: &str = "fractional coordinates are unsupported";
    for (needle, replacement) in [
        ("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=-3|LOCATION.X_FRAC=50000|LOCATION.Y=8"),
        ("LOCATION.X=-3|LOCATION.Y=8", "LOCATION.X=-3|LOCATION.Y=8|LOCATION.Y_FRAC=0"),
        ("|RECORD=17|LOCATION.X=20|LOCATION.Y=8|TEXT=GND", "|RECORD=17|LOCATION.X=20|LOCATION.X_FRAC=50000|LOCATION.Y=8|TEXT=GND"),
        ("|RECORD=17|LOCATION.X=20|LOCATION.Y=8|TEXT=GND", "|RECORD=17|LOCATION.X=20|LOCATION.Y=8|LOCATION.Y_FRAC=25000|TEXT=GND"),
        ("|RECORD=29|LOCATION.X=14|LOCATION.Y=8", "|RECORD=29|LOCATION.X=14|LOCATION.X_FRAC=50000|LOCATION.Y=8"),
        ("|RECORD=29|LOCATION.X=14|LOCATION.Y=8", "|RECORD=29|LOCATION.X=14|LOCATION.Y=8|LOCATION.Y_FRAC=50000"),
        (
            "|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n",
            "|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1|LOCATION.X_FRAC=50000\n",
        ),
    ] {
        let shifted = SHEET.replacen(needle, replacement, 1);
        assert!(matches!(read_schematic_nets(shifted.as_bytes()), Err(NetReadError::Sheet { reason: FRAC, .. })));
    }
    let frac_length = SHEET.replacen("PINLENGTH=5", "PINLENGTH=5|PINLENGTH_FRAC=25000", 1);
    assert!(matches!(read_schematic_nets(frac_length.as_bytes()), Err(NetReadError::Sheet { reason: "fractional pin length is unsupported", .. })));
    let frac_wire = SHEET.replacen("X1=2|Y1=8", "X1=2|X1_FRAC=50000|Y1=8", 1);
    assert!(matches!(read_schematic_nets(frac_wire.as_bytes()), Err(NetReadError::Sheet { reason: "wire coordinate index is out of range", .. })));
}

/// Mirrored parts, 270-degree orientation, alternate display modes, and non-standard kinds fail closed.
#[test]
fn rejects_unverified_component_attributes() {
    const PART_LINE: &str = "|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n";
    for (extra, expected_reason) in [
        ("|ISMIRRORED=T", "mirrored components are unsupported"),
        ("|ISMIRRORED=TRUE", "mirrored components are unsupported"),
        ("|ISMIRRORED=1", "mirrored components are unsupported"),
        ("|ISMIRRORED=F|ISMIRRORED=T", "repeated property"),
        ("|ORIENTATION=3", "component orientation is outside the verified subset"),
        ("|ORIENTATION=-1", "component orientation is outside the verified subset"),
        ("|DISPLAYMODE=1", "only single-unit, single-display parts are supported"),
        ("|COMPONENTKIND=1", "only standard component kinds are supported"),
        ("|COMPONENTKIND=2", "only standard component kinds are supported"),
        ("|COMPONENTKIND=-1", "only standard component kinds are supported"),
        ("|COMPONENTKIND=0|COMPONENTKIND=2", "repeated property"),
        ("|COMPONENTKIND=0|COMPONENTKIND=0", "repeated property"),
        ("|componentkind=2", "only standard component kinds are supported"),
        ("|COMPONENTKIND=Graphical", "expected a whole number in range"),
    ] {
        let modified = SHEET.replacen(PART_LINE, &format!("|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1{extra}\n"), 1);
        assert!(matches!(read_schematic_nets(modified.as_bytes()), Err(NetReadError::Sheet { reason, .. }) if reason == expected_reason));
    }
}

/// Non-passive pins, hidden pins, hidden-pin net links, and alternate-display pins fail closed.
#[test]
fn rejects_unverified_pin_attributes() {
    const PIN: &str = "|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=-3|LOCATION.Y=8|PINLENGTH=5|PINCONGLOMERATE=0|ELECTRICAL=4\n";
    for (replacement, expected_reason) in [
        (PIN.replace("ELECTRICAL=4", "ELECTRICAL=0"), "only passive pins are supported"),
        (PIN.replace("ELECTRICAL=4", "ELECTRICAL=7"), "only passive pins are supported"),
        (PIN.replace("|ELECTRICAL=4", ""), "only passive pins are supported"),
        (PIN.replace("ELECTRICAL=4", "ELECTRICAL=4|ELECTRICAL=0"), "repeated property"),
        (PIN.replace("PINCONGLOMERATE=0", "PINCONGLOMERATE=4"), "hidden pins are unsupported"),
        (PIN.replace("PINCONGLOMERATE=0", "PINCONGLOMERATE=36"), "hidden pins are unsupported"),
        (PIN.replace("PINCONGLOMERATE=0", "PINCONGLOMERATE=3"), "pin direction is outside the verified subset"),
        (PIN.replace("|ELECTRICAL=4", "|ELECTRICAL=4|CONNECTTO=VCC"), "hidden-pin net connections are unsupported"),
        (PIN.replace("|ELECTRICAL=4", "|ELECTRICAL=4|OWNERPARTDISPLAYMODE=1"), "expected a pin of the active unit with positive length"),
    ] {
        let modified = SHEET.replacen(PIN, &replacement, 1);
        assert!(matches!(read_schematic_nets(modified.as_bytes()), Err(NetReadError::Sheet { reason, .. }) if reason == expected_reason));
    }
}

/// The public API returns frame errors unchanged rather than salvaging a partial netlist.
#[test]
fn preserves_framing_failures() {
    assert!(matches!(read_schematic_nets(SHEET.trim_end().as_bytes()), Err(NetReadError::Frame(FrameError::Truncated { .. }))));
}
