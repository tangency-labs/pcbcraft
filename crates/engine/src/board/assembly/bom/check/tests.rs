use super::super::tests::{LITE, Schematic, schematic};
use super::CHECK_BOM;
use crate::{
    Session,
    board::assembly::{
        tests::{apply, metadata},
        variants::{CREATE_VARIANT, SET_VARIANT_POPULATION},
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
    for params in [
        json!({"required_fields":["MPN","MPN"]}),
        json!({"required_fields":[""]}),
        json!({"severity":{"part_number.missing":"info"}}),
        json!({"severity":{"obsolete":"error"}}),
    ] {
        assert!(s.execute(CHECK_BOM, &params).is_err(), "{params}");
    }
}
