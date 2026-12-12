//! Library data reaches instance fields when a manufacturer is chosen, without overwriting user edits.
use super::*;
use crate::{
    part_instances::INSPECT_FIELDS,
    schematic::fields::{Field, Metadata},
};

/// Generic part description, used when the orderable has no Description specification.
const GENERIC: &str = "Generic test resistor";

/// The demo resistor with a description, two text fields, one choice field and a Description
/// text field in its category, plus a second orderable that lacks the datasheet and Marking.
fn session() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut documents = documents();
    let mut part: Json = serde_json::from_str(&documents["parts/resistor.json"]).unwrap();
    part["format"] = json!("pcbcraft-part/6");
    part["description"] = json!(GENERIC);
    part["fixed_parameters"] = json!({"pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"}});
    documents.insert("parts/resistor.json".into(), part.to_string());
    let mut category: Json = serde_json::from_str(&documents["categories/resistor.json"]).unwrap();
    for (id, name) in [("parts-demo:summary", "description"), ("parts-demo:series", "Series"), ("parts-demo:marking", "Marking")] {
        category["fields"][id] = json!({"name":name,"value_type":{"type":"text"}});
    }
    documents.insert("categories/resistor.json".into(), category.to_string());
    let mut a: Json = serde_json::from_str(&documents["manufacturer-parts/test-resistor.json"]).unwrap();
    for (id, value) in [("parts-demo:summary", "Thick film 0.1 ohm"), ("parts-demo:series", "TS"), ("parts-demo:marking", "R10")] {
        a["specifications"][id] = json!({"type":"text","value":value});
    }
    documents.insert("manufacturer-parts/test-resistor.json".into(), a.to_string());
    let mut b = a.clone();
    b["id"] = json!("test-resistor-b");
    b["manufacturer"] = json!("Other Maker");
    b["mpn"] = json!("TEST-B");
    b.as_object_mut().unwrap().remove("datasheet");
    b["specifications"] = json!({
        "pcbcraft:resistance":{"type":"quantity","value":"0.1","unit":"Ohm"},
        "parts-demo:technology":{"type":"choice","value":"thin-film"},
        "parts-demo:series":{"type":"text","value":"TB"}
    });
    documents.insert("manufacturer-parts/test-resistor-b.json".into(), b.to_string());
    let loaded = session.execute(sources::LOAD, &json!({"source":"native-parts","documents":documents})).unwrap();
    assert_eq!(loaded[0]["problems"], json!([]), "{loaded}");
    session
}

/// The manufacturer parameters of `part.set_selection` and `schematic.place_part` for one record.
fn choose(session: &Session, id: &str) -> Json {
    let record = session.libraries.manufacturer_part(&Reference { library: "parts-demo".into(), id: id.into(), revision: 1 }).unwrap();
    json!({"manufacturer":record.reference(),"manufacturer_digest":sources::manufacturer_digest(&record)})
}

/// Place the resistor, optionally with one orderable record, and return its component ID.
fn place(session: &mut Session, manufacturer: Option<&str>) -> String {
    let mut params = placement(session, false);
    if let Some(id) = manufacturer {
        params.as_object_mut().unwrap().extend(choose(session, id).as_object().unwrap().clone());
    }
    apply(session, PLACE_PART, params);
    session.snapshot().unwrap().components().last().unwrap().id()
}

/// Field values by display name, standard and custom alike.
fn values(session: &Session) -> BTreeMap<String, String> {
    let project = session.snapshot().unwrap();
    project.components().last().unwrap().metadata.fields.values().map(|f| (f.name.clone(), f.value.clone())).collect()
}

/// Expected name/value pairs.
fn expect(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect()
}

/// The ID of the custom field with this display name.
fn custom_id(session: &Session, name: &str) -> String {
    let project = session.snapshot().unwrap();
    project.components().last().unwrap().metadata.fields.iter().find(|(_, f)| f.name == name).unwrap().0.clone()
}

/// Type into one field the way the component table does.
fn edit(session: &mut Session, component: &str, id: &str, name: &str, value: &str) {
    apply(session, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"fields":{id:{"name":name,"value":value}}}]}));
}

const FILLED_A: [(&str, &str); 7] = [
    ("Datasheet", "https://example.invalid/test-resistor.pdf"),
    ("Description", "Thick film 0.1 ohm"),
    ("Manufacturer", "Illustrative Manufacturer"),
    ("Manufacturer part number", "TEST-R100M-0603"),
    ("Marking", "R10"),
    ("Series", "TS"),
    ("Technology", "thick-film"),
];

/// The standard fields come from the orderable; text and choice specifications become named
/// custom fields; quantities stay requirements, and the Description specification is not repeated.
#[test]
fn placing_an_orderable_fills_standard_and_text_fields() {
    let mut session = session();
    place(&mut session, Some("test-resistor-100m"));
    assert_eq!(values(&session), expect(&FILLED_A));
    let project = session.snapshot().unwrap();
    let fields = &project.components().last().unwrap().metadata.fields;
    for id in ["datasheet", "description", "manufacturer", "manufacturer_part_number"] {
        assert!(fields.contains_key(id), "{id}");
    }
    assert!(project.symbols().iter().all(|symbol| symbol.field_layout.is_empty()), "filled fields stay hidden on the sheet");
}

/// A generic placement fills only the generic part's description.
#[test]
fn placing_a_generic_part_fills_only_its_description() {
    let mut session = session();
    place(&mut session, None);
    assert_eq!(values(&session), expect(&[("Description", GENERIC)]));
}

/// An orderable without a datasheet leaves that field absent, and the generic description fills in.
#[test]
fn a_missing_datasheet_leaves_the_field_absent() {
    let mut session = session();
    place(&mut session, Some("test-resistor-b"));
    assert_eq!(
        values(&session),
        expect(&[
            ("Description", GENERIC),
            ("Manufacturer", "Other Maker"),
            ("Manufacturer part number", "TEST-B"),
            ("Series", "TB"),
            ("Technology", "thin-film"),
        ])
    );
}

/// Changing the orderable updates or removes untouched fields, keeps edited ones, in one undo step.
#[test]
fn changing_the_orderable_follows_untouched_fields_only() {
    let mut session = session();
    let component = place(&mut session, Some("test-resistor-100m"));
    let series = custom_id(&session, "Series");
    edit(&mut session, &component, &series, "Series", "Mine");
    edit(&mut session, &component, "datasheet", "Datasheet", "https://example.invalid/own.pdf");
    let before = session.snapshot().unwrap();
    let mut params = choose(&session, "test-resistor-b");
    params["component"] = json!(component);
    apply(&mut session, SET_PART, params);
    assert_eq!(
        values(&session),
        expect(&[
            ("Datasheet", "https://example.invalid/own.pdf"),
            ("Description", GENERIC),
            ("Manufacturer", "Other Maker"),
            ("Manufacturer part number", "TEST-B"),
            ("Series", "Mine"),
            ("Technology", "thin-film"),
        ])
    );
    assert_eq!(custom_id(&session, "Series"), series);
    session.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

/// Clearing the orderable removes only fields still holding its values.
#[test]
fn clearing_the_orderable_clears_only_untouched_fields() {
    let mut session = session();
    let component = place(&mut session, Some("test-resistor-100m"));
    edit(&mut session, &component, "manufacturer", "Manufacturer", "Own choice");
    let marking = custom_id(&session, "Marking");
    edit(&mut session, &component, &marking, "Marking", "X1");
    apply(&mut session, SET_PART, json!({"component":component,"manufacturer":null}));
    assert_eq!(values(&session), expect(&[("Description", GENERIC), ("Manufacturer", "Own choice"), ("Marking", "X1")]));
}

/// A removed filled field takes its saved sheet appearance with it.
#[test]
fn a_removed_field_drops_its_layout() {
    let mut session = session();
    let component = place(&mut session, Some("test-resistor-100m"));
    let marking = custom_id(&session, "Marking");
    let project = session.snapshot().unwrap();
    let unit = project.symbols().last().unwrap();
    let part = project.component(unit).unwrap();
    let layout = crate::schematic::fields::Layout { visible: true, ..Default::default() };
    let params = json!({"symbol":unit.id(),"reference":part.reference(),"value":part.value(),"field_layout":{marking.clone():layout}});
    apply(&mut session, crate::SET_SYMBOL_FIELDS, params);
    apply(&mut session, SET_PART, json!({"component":component,"manufacturer":null}));
    let project = session.snapshot().unwrap();
    assert!(project.symbols().last().unwrap().field_layout.is_empty());
    assert!(!project.components().last().unwrap().metadata.fields.contains_key(&marking));
}

/// Placement with its filled fields is one undo step.
#[test]
fn placement_and_its_fields_undo_together() {
    let mut session = session();
    let before = session.snapshot().unwrap();
    place(&mut session, Some("test-resistor-100m"));
    session.apply("edit.undo", &json!({})).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

/// A library value or name that does not fit a field is skipped, and the field limit holds.
#[test]
fn values_that_do_not_fit_are_skipped() {
    let mut session = session();
    place(&mut session, Some("test-resistor-100m"));
    let project = session.snapshot().unwrap();
    let mut selection = project.components().last().unwrap().part.clone().unwrap();
    let record = Arc::make_mut(selection.manufacturer.as_mut().unwrap());
    record.datasheet = Some(format!("https://example.invalid/{}", "x".repeat(2048)));
    record.mpn = "line\nbreak".into();
    let mut metadata = Metadata::default();
    super::super::library_fields::fill(&mut metadata, None, Some(&selection)).unwrap();
    assert!(!metadata.fields.contains_key("datasheet"));
    assert!(!metadata.fields.contains_key("manufacturer_part_number"));
    assert_eq!(metadata.fields["manufacturer"].value, "Illustrative Manufacturer");
    let mut full = Metadata::default();
    for index in 0..62 {
        full.fields.insert(format!("00000000-0000-4000-8000-{index:012}"), Field { name: format!("Own {index}"), value: String::new() });
    }
    super::super::library_fields::fill(&mut full, None, Some(&selection)).unwrap();
    assert_eq!(full.fields.len(), 64);
    full.validate().unwrap();
}

/// A change that frees stale fields and adds new ones still fits a field list already at the limit.
#[test]
fn a_full_field_list_frees_stale_fields_before_adding_new_ones() {
    let mut session = session();
    place(&mut session, Some("test-resistor-100m"));
    let project = session.snapshot().unwrap();
    let selection = project.components().last().unwrap().part.clone().unwrap();
    let mut previous = selection.clone();
    Arc::make_mut(previous.manufacturer.as_mut().unwrap()).datasheet = None;
    let mut next = selection;
    Arc::make_mut(next.manufacturer.as_mut().unwrap()).specifications.clear();
    let mut metadata = Metadata::default();
    super::super::library_fields::fill(&mut metadata, None, Some(&previous)).unwrap();
    let mut index = 0;
    while metadata.fields.len() < 64 {
        metadata.fields.insert(format!("00000000-0000-4000-8000-{index:012}"), Field { name: format!("Own {index}"), value: String::new() });
        index += 1;
    }
    super::super::library_fields::fill(&mut metadata, Some(&previous), Some(&next)).unwrap();
    assert_eq!(metadata.fields["datasheet"].value, "https://example.invalid/test-resistor.pdf");
    assert!(!metadata.fields.values().any(|field| field.name == "Marking"));
    metadata.validate().unwrap();
}

/// Filled fields use the ordinary field storage and survive save and reopen.
#[test]
fn filled_fields_survive_save_and_reopen() {
    let mut session = session();
    place(&mut session, Some("test-resistor-100m"));
    let project = session.snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let reopened = decode_documents(&documents).unwrap();
    assert_eq!(reopened.components().last().unwrap().metadata, project.components().last().unwrap().metadata);
    assert_eq!(encode_documents(reopened).unwrap(), documents);
}

/// The component table rows (`part.inspect_fields`) carry the filled columns.
#[test]
fn component_rows_list_the_filled_fields() {
    let mut session = session();
    place(&mut session, Some("test-resistor-100m"));
    let reply = session.execute(INSPECT_FIELDS, &json!({})).unwrap();
    let fields = &reply["components"][0]["fields"];
    assert_eq!(fields["manufacturer"]["value"], "Illustrative Manufacturer");
    assert_eq!(fields["manufacturer_part_number"]["value"], "TEST-R100M-0603");
    assert_eq!(fields["datasheet"]["value"], "https://example.invalid/test-resistor.pdf");
    let names: Vec<_> = fields.as_object().unwrap().values().map(|f| f["name"].as_str().unwrap()).collect();
    for name in ["Series", "Marking", "Technology"] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
}
