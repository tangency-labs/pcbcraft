use super::super::tests::{LITE, Schematic, schematic};
use super::{CHECK_BOM, MAX_REQUIRED};
use crate::{
    Session,
    board::assembly::{
        tests::{apply, component_of, metadata},
        variants::{CREATE_VARIANT, SET_VARIANT_POPULATION},
    },
    board::{
        assignment::{ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT},
        definition::basic_components,
    },
};
use serde_json::{Value, json};

fn check(s: &mut Session, params: Value) -> Value {
    s.execute(CHECK_BOM, &params).unwrap()
}

/// The rule, severity, designators and message of every finding.
fn brief(reply: &Value) -> Vec<[String; 4]> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let entry = |finding: &Value| {
        let references: Vec<_> = finding["references"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(finding["components"].as_array().unwrap().len(), references.len());
        [text(&finding["rule"]), text(&finding["severity"]), references.join(","), text(&finding["message"])]
    };
    reply["findings"].as_array().unwrap().iter().map(entry).collect()
}

fn symbol(s: &Session, index: usize) -> String {
    s.project().unwrap().symbols()[index].id()
}

/// Give a part the manufacturer and part number, with one more field.
fn order(s: &mut Session, index: usize, manufacturer: &str, number: &str) {
    let id = symbol(s, index);
    let fields = json!({"manufacturer":{"name":"Manufacturer","value":manufacturer},
        "manufacturer_part_number":{"name":"MPN","value":number},"datasheet":{"name":"Datasheet","value":"https://example.invalid/r.pdf"}});
    metadata(s, &id, fields, &[]);
}

/// A part without a number is one finding that names it, at the level asked for. Parts that are
/// not fitted or not on the BOM give none, and the check edits nothing.
#[test]
fn parts_without_a_number_are_listed_unless_left_out() {
    let Schematic { mut s, parts: [_, _, r3] } = schematic();
    let revision = s.revision();
    let expected = |severity: &str| vec![["part_number.missing", severity, "R3", "No manufacturer part number."].map(str::to_owned)];
    let reply = check(&mut s, json!({}));
    assert_eq!(brief(&reply), expected("warning"));
    assert_eq!(reply["findings"][0]["components"], json!([r3]));
    assert_eq!(reply["counts"], json!({"error":0,"warning":1}));
    assert_eq!(brief(&check(&mut s, json!({"severity":{"part_number.missing":"error"}}))), expected("error"));
    assert!(brief(&check(&mut s, json!({"severity":{"part_number.missing":"off"}}))).is_empty());
    assert_eq!(s.revision(), revision);

    apply(&mut s, CREATE_VARIANT, json!({"variant":LITE,"name":"Lite"}));
    apply(&mut s, SET_VARIANT_POPULATION, json!({"variant":LITE,"population":{r3: false}}));
    assert!(brief(&check(&mut s, json!({"variant":LITE}))).is_empty());
    let id = symbol(&s, 2);
    metadata(&mut s, &id, json!({}), &["exclude_from_bom"]);
    assert!(brief(&check(&mut s, json!({}))).is_empty());
}

/// One number on parts with other values, footprints or makers is one finding that names what
/// differs. A blank footprint is unknown, and case does not make another number or maker.
#[test]
fn one_number_for_different_parts_is_a_conflict() {
    let Schematic { mut s, .. } = schematic();
    order(&mut s, 2, "YAGEO", "rc0402fr-0710kl");
    let found = brief(&check(&mut s, json!({})));
    let conflict = |message: &str| vec![["part_number.conflict", "error", "R1,R2,R3", message].map(str::to_owned)];
    assert_eq!(found, conflict("Part number RC0402FR-0710KL is used with different values 10k, 4k7."));
    order(&mut s, 2, "Vishay", "RC0402FR-0710KL");
    let found = brief(&check(&mut s, json!({})));
    assert_eq!(found, conflict("Part number RC0402FR-0710KL is used with different values 10k, 4k7; manufacturers Yageo, Vishay."));
    let id = symbol(&s, 2);
    apply(&mut s, crate::SET_SYMBOL_FIELDS, json!({"symbol":id,"value":"10k"}));
    order(&mut s, 2, "Yageo", "RC0402FR-0710KL");
    assert!(brief(&check(&mut s, json!({}))).is_empty(), "the missing footprint of R3 is not a difference");
}

/// Required fields are BOM columns by name in any case. An empty cell is a finding for the line,
/// and so is a name that no part has; errors come first.
#[test]
fn required_fields_must_be_filled() {
    let Schematic { mut s, .. } = schematic();
    let reply = check(&mut s, json!({"required_fields":["lcsc","Datasheet"]}));
    let found = brief(&reply);
    let own = |rows: &[[&str; 4]]| rows.iter().map(|row| row.map(str::to_owned)).collect::<Vec<_>>();
    assert_eq!(
        found,
        own(&[
            ["field.required", "error", "R1,R2", "Datasheet is empty."],
            ["field.required", "error", "R3", "lcsc is empty."],
            ["field.required", "error", "R3", "Datasheet is empty."],
            ["part_number.missing", "warning", "R3", "No manufacturer part number."],
        ])
    );
    let unused = check(&mut s, json!({"required_fields":["Cost"],"severity":{"part_number.missing":"off","field.required":"warning"}}));
    assert_eq!(
        brief(&unused),
        own(&[["field.required", "warning", "R1,R2", "Cost is empty."], ["field.required", "warning", "R3", "Cost is empty."]])
    );
    let filled = json!({"required_fields":["Reference","references","Component ID"," quantity "],"severity":{"part_number.missing":"off"}});
    assert!(brief(&check(&mut s, filled)).is_empty(), "the BOM fills these itself");
    let twice = json!({"required_fields":["LCSC"," lcsc"],"severity":{"part_number.missing":"off"}});
    assert_eq!(brief(&check(&mut s, twice)), own(&[["field.required", "error", "R3", "LCSC is empty."]]));
    let many: Vec<_> = (0..=MAX_REQUIRED).map(|index| format!("Field {index}")).collect();
    for params in [
        json!({"required_fields":["MPN","MPN"]}),
        json!({"required_fields":[""]}),
        json!({"required_fields":many}),
        json!({"severity":{"part_number.missing":"info"}}),
        json!({"severity":{"obsolete":"error"}}),
    ] {
        assert!(matches!(s.check_bom(&params), Err(crate::CommandError::InvalidParams(_))), "{params}");
        assert!(s.execute(CHECK_BOM, &params).is_err(), "{params}");
    }
}

/// A part whose footprint choice changed after it was placed is a finding until the board is
/// updated. A part that is not placed is counted as unknown.
#[test]
fn a_board_with_the_previous_footprint_is_a_finding() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let assign = |s: &mut Session, component: &str, id: &str| {
        let footprint = basic_components(id).unwrap();
        let request = json!({"component":component,"library":footprint.library,"definition":footprint.id,
            "definition_revision":footprint.revision,"mapping":{"1":"1","2":"2"}});
        apply(s, ASSIGN_FOOTPRINT, request);
        footprint.name.clone()
    };
    let mut parts = Vec::new();
    let mut first = String::new();
    for x in [0, 10_000_000] {
        apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
        let placed = s.project().unwrap().symbols().last().unwrap().id();
        let component = component_of(&s, &placed);
        first = assign(&mut s, &component, "resistor-0603");
        parts.push(component);
    }
    apply(&mut s, PLACE_ASSIGNED_FOOTPRINT, json!({"component":parts[0],"x_nm":0,"y_nm":0}));
    apply(&mut s, crate::INITIALIZE_UPDATE_BASELINE, json!({}));
    let only = json!({"severity":{"part_number.missing":"off"}});
    let reply = check(&mut s, only.clone());
    assert_eq!((brief(&reply), &reply["unknown"]), (Vec::new(), &json!({"package.mismatch":1})));
    let second = assign(&mut s, &parts[0], "resistor-0402");
    let reply = check(&mut s, only);
    let message = format!("The board has footprint {first}, but {second} is assigned. Run Update PCB.");
    assert_eq!(brief(&reply), [["package.mismatch", "error", "R1", &message].map(str::to_owned)]);
    assert_eq!(reply["findings"][0]["components"], json!([parts[0]]));
    let off = check(&mut s, json!({"severity":{"package.mismatch":"off","part_number.missing":"off"}}));
    assert_eq!((brief(&off), &off["unknown"]), (Vec::new(), &json!({"package.mismatch":0})));
}
