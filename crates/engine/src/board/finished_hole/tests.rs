//! Tolerance and press-fit records in footprint definitions.

use super::{FinishedHole, Tolerance};
use crate::board::definition::{CURRENT_FORMAT, CircularNpth, FINISHED_HOLE_FORMAT, FootprintDefinition, read_saved, write_format, write_saved};
use crate::schematic::Point;

const PRESS_FIT: FinishedHole = FinishedHole { tolerance: None, press_fit: true };

/// Requirements with only a tolerance.
fn limits(plus_nm: i64, minus_nm: i64) -> FinishedHole {
    FinishedHole { tolerance: Some(Tolerance { plus_nm, minus_nm }), press_fit: false }
}

/// A pin header whose pads have plated 1 mm drills.
fn header() -> FootprintDefinition {
    (*crate::board::definition::basic_components("header-1x03-254").unwrap()).clone()
}

/// Write the definition in the format its records need.
fn saved(definition: &mut FootprintDefinition) -> Result<Vec<u8>, String> {
    definition.format = write_format(&definition.pads, &definition.non_plated_holes, &definition.artwork, &definition.rule_areas).into();
    write_saved(definition)
}

/// For a 1 mm hole, a one-sided tolerance, a minus of 999 999 nm and press-fit on a plated hole
/// are accepted. An empty record, press-fit on a non-plated hole, zero both ways, a negative or
/// over-1 mm limit and a minus that reaches the hole are refused with their reasons, and so is a
/// record on a pad without a hole.
#[test]
fn a_record_needs_something_to_say_and_a_hole_it_fits() {
    let diameter = 1_000_000;
    limits(50_000, 0).validate(diameter, false).unwrap();
    limits(0, 999_999).validate(diameter, true).unwrap();
    PRESS_FIT.validate(diameter, true).unwrap();
    for (hole, plated, reason) in [
        (FinishedHole::default(), true, "needs a tolerance or press_fit"),
        (PRESS_FIT, false, "only a plated hole"),
        (limits(0, 0), true, "above 0"),
        (limits(-1, 0), true, "0 to 1 mm"),
        (limits(1_000_001, 0), true, "0 to 1 mm"),
        (limits(0, 1_000_000), true, "smaller than the hole"),
    ] {
        let error = hole.validate(diameter, plated).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let mut definition = header();
    definition.format = FINISHED_HOLE_FORMAT.into();
    let pad = &mut definition.pads[0];
    (pad.copper, pad.drill_nm, pad.finished_hole) = (crate::board::definition::CopperBinding::ComponentSide, None, Some(PRESS_FIT));
    assert_eq!(definition.validate().unwrap_err(), format!("pad {}: finished_hole needs a pad with a hole", definition.pads[0].number));
}

#[test]
fn requirements_read_beside_a_hole_size() {
    assert_eq!(limits(50_000, 50_000).describe(), "±0.05 mm");
    assert_eq!(FinishedHole { press_fit: true, ..limits(100_000, 0) }.describe(), "+0.1/−0 mm, press-fit");
    assert_eq!(PRESS_FIT.describe(), "press-fit");
}

/// Adding and removing a castellation keeps the hole requirements and selects the lowest compatible tags.
#[test]
fn castellated_and_finished_hole_round_trip() {
    use crate::authoring::Item;

    let mut definition = header();
    let requirements = FinishedHole { press_fit: true, ..limits(90_000, 60_000) };
    definition.pads[0].finished_hole = Some(requirements);
    let unmarked = saved(&mut definition).unwrap();
    assert_eq!(definition.format, "pcbcraft-footprint/25");
    let original = Item::edit_footprint(&definition).unwrap();
    assert_eq!(original.format(), "pcbcraft-library-item/18");

    definition.pads[0].castellated = true;
    let native = saved(&mut definition).unwrap();
    let mut reopened = (*read_saved(&native).unwrap()).clone();
    assert_eq!(reopened.format, "pcbcraft-footprint/26");
    assert_eq!(write_saved(&reopened).unwrap(), native);
    let draft = Item::edit_footprint(&reopened).unwrap().encode().unwrap();
    let item = Item::decode(&draft).unwrap();
    assert_eq!(item.format(), "pcbcraft-library-item/19");
    assert_eq!(item.encode().unwrap(), draft);
    let exported = item.export_native().unwrap();
    assert_eq!(exported["format"], "pcbcraft-footprint/26");
    assert_eq!(exported["pads"][0]["castellated"], true);
    assert_eq!(exported["pads"][0]["finished_hole"], serde_json::to_value(requirements).unwrap());

    let mut downgraded: serde_json::Value = serde_json::from_slice(&draft).unwrap();
    downgraded["format"] = "pcbcraft-library-item/18".into();
    assert!(Item::decode(&serde_json::to_vec(&downgraded).unwrap()).is_err());
    reopened.format = FINISHED_HOLE_FORMAT.into();
    assert!(write_saved(&reopened).unwrap_err().contains("castellated"));
    reopened.pads[0].castellated = false;
    assert_eq!(saved(&mut reopened).unwrap(), unmarked);
    assert_eq!(Item::edit_footprint(&reopened).unwrap().encode().unwrap(), original.encode().unwrap());
}

/// Without castellations, format 25 holds a tolerance or press-fit and needs one on a pad or a hole. A
/// footprint without any keeps format 22.
#[test]
fn requirements_need_and_keep_format_25() {
    let mut definition = header();
    let plain = saved(&mut definition).unwrap();
    assert_eq!(definition.format, CURRENT_FORMAT);
    assert!(!String::from_utf8(plain).unwrap().contains("finished_hole"));

    definition.pads[0].finished_hole = Some(FinishedHole { press_fit: true, ..limits(90_000, 60_000) });
    assert!(write_saved(&definition).unwrap_err().contains(FINISHED_HOLE_FORMAT));
    let bytes = saved(&mut definition).unwrap();
    assert_eq!(definition.format, FINISHED_HOLE_FORMAT);
    assert_eq!(*read_saved(&bytes).unwrap(), definition);
    let spelled =
        String::from_utf8(bytes).unwrap().replace("\"press_fit\": true", "\"press_fit\": false").replace("\"press_fit\":true", "\"press_fit\":false");
    assert!(read_saved(spelled.as_bytes()).is_err(), "an unset press-fit is left out");

    definition.pads[0].finished_hole = None;
    assert!(write_saved(&definition).unwrap_err().contains("requires a hole tolerance or press-fit"));
    let center = Point { x_nm: 0, y_nm: 5_000_000 };
    let hole = CircularNpth { center, diameter_nm: 2_000_000, machining: Vec::new(), finished_hole: Some(limits(50_000, 0)) };
    definition.non_plated_holes = vec![hole];
    let bytes = saved(&mut definition).unwrap();
    assert_eq!(*read_saved(&bytes).unwrap(), definition);
    definition.non_plated_holes[0].finished_hole = Some(PRESS_FIT);
    assert!(definition.validate().unwrap_err().contains("non-plated hole: only a plated hole"));
}
