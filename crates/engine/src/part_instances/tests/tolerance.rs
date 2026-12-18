//! The standard `pcbcraft:tolerance` requirement: set as percent text through `part.set_fields`,
//! reported by inspection and the component table, listed in the BOM, refused whole when invalid.
use super::{apply, documents, placement};
use crate::{
    BOM, CommandError, EXPORT_BOM, PLACE_RESISTOR, Session,
    library::parts::{Requirement, Value, tolerance::TOLERANCE},
    part_instances::{INSPECT_FIELDS, PLACE_PART, SET_FIELDS, SET_PART},
    persistence::{decode_documents, encode_documents},
};
use serde_json::{Value as Json, json};
use std::sync::Arc;

/// A schematic-only project with the native example resistor placed at 11 kΩ, without an MPN,
/// and one uncategorized basic resistor. Returns the session and the native part's component ID.
fn fixture() -> (Session, String) {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    let loaded = s.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":documents()})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap()["problems"], json!([]));
    let mut params = placement(&s, false);
    params["value"] = json!("11k");
    apply(&mut s, PLACE_PART, params);
    apply(&mut s, PLACE_RESISTOR, json!({"x_nm":10_160_000,"y_nm":0}));
    let id = s.project().unwrap().components().next().unwrap().id();
    (s, id)
}

/// Submit one `part.set_fields` request against the current revision.
fn set_fields(s: &mut Session, edits: Json) -> Result<Json, CommandError> {
    s.execute(SET_FIELDS, &json!({"edits":edits,"expected_revision":s.revision()}))
}

/// The native part's tolerance as the component table reports it.
fn row_tolerance(s: &mut Session, id: &str) -> Json {
    let rows = s.execute(INSPECT_FIELDS, &json!({})).unwrap();
    rows["components"].as_array().unwrap().iter().find(|row| row["component"] == id).unwrap().get("tolerance").cloned().unwrap_or(Json::Null)
}

/// The per-part BOM's headers and the first row's cell under `header`, if that column exists.
fn bom_cell(s: &mut Session, header: &str) -> (Vec<String>, Option<String>) {
    let bom = s.execute(BOM, &json!({})).unwrap();
    let columns: Vec<String> = serde_json::from_value(bom["columns"].clone()).unwrap();
    let cell = columns.iter().position(|column| column == header).map(|index| bom["rows"][0][index].as_str().unwrap().to_owned());
    (columns, cell)
}

/// Percent text is stored as an at-most ratio requirement, inspected, listed in the BOM after
/// Description, kept through save and reopen, and undone and redone as one step. A part without
/// a tolerance saves the same bytes, and its BOM has no Tolerance column.
#[test]
fn tolerance_is_set_inspected_listed_in_the_bom_and_undone() {
    let (mut s, id) = fixture();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(encode_documents(reopened).unwrap(), saved, "a part without tolerance saves the same bytes after reopening");
    let (plain_columns, none) = bom_cell(&mut s, "Tolerance");
    assert_eq!(none, None);
    assert_eq!(row_tolerance(&mut s, &id), Json::Null);
    let revision = s.revision();

    let reply = set_fields(&mut s, json!([{"component":id,"tolerance":"±1%"}])).unwrap();
    assert_eq!(reply["changes"], json!([{"component":id,"reference":"R1","field":TOLERANCE,"old":null,"new":"1%"}]));
    assert_eq!(s.revision(), revision + 1);
    let project = s.project().unwrap();
    let selection = project.components().next().unwrap().part.as_ref().unwrap();
    let stored = Requirement::AtMost { value: Value::Quantity { value: "0.01".into(), unit: "1".into() } };
    assert_eq!(selection.requirements.get(TOLERANCE), Some(&stored));
    assert_eq!(selection.inspect()["tolerance"], "1%");
    assert_eq!(s.inspect()["project"]["components"][0]["part"]["tolerance"], "1%");
    assert_eq!(row_tolerance(&mut s, &id), "1%");
    let (columns, cell) = bom_cell(&mut s, "Tolerance");
    assert_eq!(cell.as_deref(), Some("1%"));
    let description = columns.iter().position(|column| column == "Description").unwrap();
    assert_eq!(columns[description + 1], "Tolerance");
    assert_eq!(columns.len(), plain_columns.len() + 1);
    let csv = s.execute(EXPORT_BOM, &json!({"format":"csv"})).unwrap();
    let contents = csv["file"]["contents"].as_str().unwrap();
    assert!(contents.lines().next().unwrap().contains(",Description,Tolerance,"), "{contents}");
    assert!(contents.contains(",1%,"), "{contents}");

    // The table's own text submitted again changes nothing and adds no undo step.
    let unchanged = set_fields(&mut s, json!([{"component":id,"tolerance":"1%"}])).unwrap();
    assert_eq!(unchanged["changes"], json!([]));
    assert_eq!(s.revision(), revision + 1);

    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut reader = Session::default();
    reader.open_snapshot(decode_documents(&documents).unwrap());
    assert_eq!(row_tolerance(&mut reader, &id), "1%");

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(row_tolerance(&mut s, &id), Json::Null);
    assert_eq!(bom_cell(&mut s, "Tolerance").0, plain_columns);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(row_tolerance(&mut s, &id), "1%");

    let cleared = set_fields(&mut s, json!([{"component":id,"tolerance":""}])).unwrap();
    assert_eq!(cleared["changes"][0]["new"], Json::Null);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// A bad tolerance refuses the whole request, including valid rows before it; the Value still
/// refuses tolerance text and explains where it goes.
#[test]
fn bad_tolerance_and_value_text_are_refused_without_partial_state() {
    let (mut s, id) = fixture();
    let basic = s.project().unwrap().components().last().unwrap().id();
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for bad in ["abc", "-1%", "0%", "150%", "0.01"] {
        let edits = json!([{"component":basic,"value":"22k"},{"component":id,"value":"12k","tolerance":bad}]);
        let error = set_fields(&mut s, edits).unwrap_err().to_string();
        assert!(error.contains(&format!("{id}: {TOLERANCE}: Tolerance must be a percentage")), "{bad}: {error}");
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()), "{bad}");
        assert_eq!(s.revision(), revision);
    }
    let error = set_fields(&mut s, json!([{"component":id,"value":"11k 1%"}])).unwrap_err().to_string();
    assert!(error.contains("pcbcraft:resistance: Expected Ohm"), "{error}");
    assert!(error.contains(&format!("Enter the tolerance separately as {TOLERANCE}")), "{error}");
    let error = set_fields(&mut s, json!([{"component":basic,"tolerance":"1%"}])).unwrap_err().to_string();
    assert!(error.contains(&format!("{basic}: {TOLERANCE}: only a library part")), "{error}");
    assert_eq!(set_fields(&mut s, json!([{"component":basic,"tolerance":""}])).unwrap()["changes"], json!([]));
    let wide = json!({"component":id,"requirements":{TOLERANCE:{"operator":"at_most","value":{"type":"quantity","value":"1.5","unit":"1"}}},
        "expected_revision":s.revision()});
    let error = s.apply(SET_PART, &wide).unwrap_err().to_string();
    assert!(error.contains("Tolerance must be a percentage"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    assert_eq!(s.revision(), revision);
}

/// With no instance requirement, the selected MPN's specification is the part's tolerance. A
/// tighter requirement takes precedence in the field table, but the BOM keeps the MPN's own
/// rating under Tolerance and lists the requirement beside it, so an incompatible selection
/// can't read as a part that meets it.
#[test]
fn a_selected_manufacturer_part_supplies_the_tolerance() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    s.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let params = placement(&s, true);
    apply(&mut s, PLACE_PART, params);
    let id = s.project().unwrap().components().next().unwrap().id();
    assert_eq!(row_tolerance(&mut s, &id), "1%");
    assert_eq!(bom_cell(&mut s, "Tolerance").1.as_deref(), Some("1%"));
    assert!(!bom_cell(&mut s, "Tolerance").0.iter().any(|column| column == "Required Tolerance"), "no requirement, no column");
    set_fields(&mut s, json!([{"component":id,"tolerance":"0.5%"}])).unwrap();
    assert_eq!(row_tolerance(&mut s, &id), "0.5%");
    let selection = s.project().unwrap().components().next().unwrap().part.clone().unwrap();
    assert_eq!(selection.compatibility()["status"], "does_not_meet_requirements");
    let (columns, rating) = bom_cell(&mut s, "Tolerance");
    assert_eq!(rating.as_deref(), Some("1%"), "the BOM lists the selected part's rating");
    assert_eq!(bom_cell(&mut s, "Required Tolerance").1.as_deref(), Some("0.5%"));
    let at = |header: &str| columns.iter().position(|column| column == header).unwrap();
    assert_eq!(at("Required Tolerance"), at("Tolerance") + 1);
}

/// A reusable part that fixes the tolerance accepts any spelling of the same percentage as a
/// no-op and still refuses a different one.
#[test]
fn a_fixed_tolerance_accepts_equivalent_spellings_and_refuses_others() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({TOLERANCE:{"type":"quantity","value":"0.01","unit":"1"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    s.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let mut params = placement(&s, false);
    params["value"] = json!("11k");
    apply(&mut s, PLACE_PART, params);
    let id = s.project().unwrap().components().next().unwrap().id();
    assert_eq!(row_tolerance(&mut s, &id), "1%");
    let before = s.snapshot().unwrap();
    let revision = s.revision();
    for same in ["1%", "±1%", "+/- 1 %"] {
        assert_eq!(set_fields(&mut s, json!([{"component":id,"tolerance":same}])).unwrap()["changes"], json!([]), "{same}");
        assert_eq!(s.revision(), revision, "{same}");
    }
    let error = set_fields(&mut s, json!([{"component":id,"tolerance":"2%"}])).unwrap_err().to_string();
    assert!(error.contains(&format!("{TOLERANCE} is fixed by the reusable part")), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
}

/// A fixed tolerance outside the range a new requirement may take (0%, 150%) is still a no-op
/// in any spelling, since the fixed value is compared before the range check; other text keeps
/// the range check.
#[test]
fn an_out_of_range_fixed_tolerance_accepts_its_own_spellings() {
    for (fixed, spellings) in [("0", ["0%", "±0%"]), ("1.5", ["150%", "±150%"])] {
        let mut s = Session::default();
        s.apply("project.new", &json!({"create_board":false})).unwrap();
        let mut documents = documents();
        let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
        part["fixed_parameters"] = json!({TOLERANCE:{"type":"quantity","value":fixed,"unit":"1"}});
        documents.insert("parts/resistor.json".into(), part.to_string());
        let loaded = s.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
        assert_eq!(loaded.as_array().unwrap().iter().find(|source| source["source"] == "native-parts").unwrap()["problems"], json!([]), "{fixed}");
        let mut params = placement(&s, false);
        params["value"] = json!("11k");
        apply(&mut s, PLACE_PART, params);
        let id = s.project().unwrap().components().next().unwrap().id();
        let revision = s.revision();
        for same in spellings {
            assert_eq!(set_fields(&mut s, json!([{"component":id,"tolerance":same}])).unwrap()["changes"], json!([]), "{fixed} {same}");
            assert_eq!(s.revision(), revision, "{same}");
        }
        let error = set_fields(&mut s, json!([{"component":id,"tolerance":"200%"}])).unwrap_err().to_string();
        assert!(error.contains("at most 100%"), "{error}");
    }
}

/// Clearing an instance requirement that repeats the selected MPN's tolerance is saved and
/// reported, even though the effective tolerance stays the same.
#[test]
fn clearing_a_requirement_equal_to_the_mpn_tolerance_is_reported() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":false})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    s.execute(crate::library::sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    let params = placement(&s, true);
    apply(&mut s, PLACE_PART, params);
    let id = s.project().unwrap().components().next().unwrap().id();
    assert_eq!(row_tolerance(&mut s, &id), "1%");
    let set = set_fields(&mut s, json!([{"component":id,"tolerance":"±1%"}])).unwrap();
    assert_eq!(set["changes"], json!([{"component":id,"reference":"R1","field":TOLERANCE,"old":"1%","new":"1%"}]));
    let revision = s.revision();
    let cleared = set_fields(&mut s, json!([{"component":id,"tolerance":""}])).unwrap();
    assert_eq!(cleared["changes"], json!([{"component":id,"reference":"R1","field":TOLERANCE,"old":"1%","new":"1%"}]));
    assert_eq!(s.revision(), revision + 1);
    let selection = s.project().unwrap().components().next().unwrap().part.clone().unwrap();
    assert_eq!(selection.requirements.get(TOLERANCE), None);
    assert_eq!(row_tolerance(&mut s, &id), "1%");
}
