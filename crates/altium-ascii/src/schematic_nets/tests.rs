use super::*;

// Deliberately synthetic: three passive components and two nets on an invented grid.
// The part records are not sorted by designator, and an inert record consumes an index.
const SHEET: &str = "\
|HEADER=Synthetic reader fixture\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n\
|RECORD=41|TEXT=fixture annotation\n\
|RECORD=1|PARTCOUNT=2|CURRENTPARTID=1|DISPLAYMODECOUNT=1\n\
|RECORD=34|OWNERINDEX=0|TEXT=R8\n\
|RECORD=34|OWNERINDEX=3|TEXT=R2\n\
|RECORD=34|OWNERINDEX=1|TEXT=C7\n\
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=-3|LOCATION.Y=8|PINLENGTH=5|PINCONGLOMERATE=0\n\
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=19|LOCATION.Y=12|PINLENGTH=5|PINCONGLOMERATE=2\n\
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=2|LOCATION.X=20|LOCATION.Y=3|PINLENGTH=7|PINCONGLOMERATE=1\n\
|RECORD=2|OWNERINDEX=0|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=-3|LOCATION.Y=40|PINLENGTH=5|PINCONGLOMERATE=0\n\
|RECORD=2|OWNERINDEX=1|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=22|LOCATION.Y=40|PINLENGTH=6|PINCONGLOMERATE=2\n\
|RECORD=2|OWNERINDEX=3|OWNERPARTID=1|DESIGNATOR=1|LOCATION.X=16|LOCATION.Y=35|PINLENGTH=5|PINCONGLOMERATE=1\n\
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

/// A wire count does not allocate unbounded memory, even when supplied by a valid integer.
#[test]
fn checks_wire_count_before_allocating_vertices() {
    let huge = SHEET.replacen("LOCATIONCOUNT=3", "LOCATIONCOUNT=9223372036854775807", 1);
    assert!(matches!(
        read_schematic_nets(huge.as_bytes()),
        Err(NetReadError::Sheet { reason: "wire vertex count is outside the reader limits", .. })
    ));
}

/// The public API returns frame errors unchanged rather than salvaging a partial netlist.
#[test]
fn preserves_framing_failures() {
    assert!(matches!(read_schematic_nets(SHEET.trim_end().as_bytes()), Err(NetReadError::Frame(FrameError::Truncated { .. }))));
}
