use super::*;
use crate::{
    PLACE_SYMBOL, SheetTarget, hierarchy, library, net_labels, persistence,
    schematic::GRID_NM as G,
    sheets::{self, page},
};

fn apply(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// A project with `count` separate sheets, in page order.
fn project(count: usize) -> (Session, Vec<SheetTarget>) {
    let mut s = Session::default();
    s.apply("project.new", &json!({})).unwrap();
    for page in 1..count {
        apply(&mut s, sheets::CREATE_SHEET, json!({"name":format!("Page {}", page + 1)}));
    }
    let order = s.project().unwrap().page_order();
    (s, order)
}

/// Place a label and return its endpoint.
fn label(s: &mut Session, sheet: SheetTarget, name: &str, style: &str, x: i64, y: i64) -> WireEndpoint {
    apply(s, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":x * G,"y_nm":y * G}));
    WireEndpoint::NetLabel(s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().id)
}

fn text(s: &Session, end: WireEndpoint, limit: u8) -> Option<String> {
    s.project().unwrap().page_references().at(end, limit).map(|shown| shown.text())
}

/// A label on three sheets lists the other two with their frame zones, and moving one updates the
/// others. Local labels and other names stay out.
#[test]
fn a_global_label_lists_its_other_sheets() {
    let (mut s, pages) = project(4);
    let first = label(&mut s, pages[0], "CLK", "global", 0, 0);
    let second = label(&mut s, pages[1], "CLK", "global", -80, -60);
    let third = label(&mut s, pages[2], "CLK", "global", 80, 40);
    let local = label(&mut s, pages[3], "CLK", "local", 0, 0);
    let other = label(&mut s, pages[3], "DATA", "global", 10, 0);
    assert_eq!(text(&s, first, 5).as_deref(), Some("[2/A1, 3/D6]"));
    assert_eq!(text(&s, second, 5).as_deref(), Some("[1/C4, 3/D6]"));
    assert_eq!(text(&s, third, 5).as_deref(), Some("[1/C4, 2/A1]"));
    assert_eq!((text(&s, local, 5), text(&s, other, 5)), (None, None));

    let WireEndpoint::NetLabel(id) = third else { panic!("a net label") };
    apply(
        &mut s,
        net_labels::SET,
        json!({"sheet":pages[2].id(),"id":format!("net-label-{id}"),"name":"CLK","style":"global","x_nm":0,"y_nm":-60 * G,"rotation":0}),
    );
    assert_eq!(text(&s, first, 5).as_deref(), Some("[2/A1, 3/A4]"));
    apply(&mut s, page::SET_TEMPLATE, json!({"sheet":pages[2].id(),"template":null}));
    assert_eq!(text(&s, first, 5).as_deref(), Some("[2/A1, 3]"), "a plain border has no zones");
}

/// Places beyond the limit are counted, labels in one zone count once, and power symbols of the
/// same name are places too.
#[test]
fn further_places_are_counted() {
    let (mut s, pages) = project(5);
    let first = label(&mut s, pages[0], "VCC", "global", 0, 0);
    for sheet in &pages[1..4] {
        label(&mut s, *sheet, "VCC", "global", 0, 0);
        label(&mut s, *sheet, "VCC", "global", 4, 4);
    }
    assert_eq!(text(&s, first, 2).as_deref(), Some("[2/C4, 3/C4, +1]"));
    assert_eq!(text(&s, first, 3).as_deref(), Some("[2/C4, 3/C4, 4/C4]"));
    let definition = s.libraries().latest_symbol("power", "vcc").unwrap();
    let digest = library::sources::symbol_digest(&definition).unwrap();
    apply(
        &mut s,
        PLACE_SYMBOL,
        json!({"sheet":pages[4].id(),"library":"power","definition":"vcc","definition_revision":definition.revision(),"definition_digest":digest,"x_nm":0,"y_nm":0}),
    );
    assert_eq!(text(&s, first, 3).as_deref(), Some("[2/C4, 3/C4, 4/C4, +1]"));
}

/// A hierarchical label and its sheet pin refer to each other, whatever other sheets use the name.
#[test]
fn a_sheet_pin_and_its_label_refer_to_each_other() {
    let (mut s, pages) = project(2);
    apply(&mut s, hierarchy::CREATE_CHILD, json!({"sheet":pages[0].id(),"name":"Child","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().find(|sheet| sheet.name == "Child").unwrap().target;
    apply(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":"EN","direction":"input","x_nm":80 * G,"y_nm":40 * G}));
    label(&mut s, pages[1], "EN", "local", 0, 0);
    let id = s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id;
    assert_eq!(text(&s, WireEndpoint::SheetPin(id), 5).as_deref(), Some("[2/D6]"));
    assert_eq!(text(&s, WireEndpoint::Label(id), 5).as_deref(), Some("[1/C4]"));
}

/// The setting is one undo step, changes no net or drawn object, and returns the project to its
/// earlier file when it is turned off.
#[test]
fn showing_references_changes_only_the_setting() {
    let (mut s, pages) = project(2);
    for sheet in &pages {
        label(&mut s, *sheet, "CLK", "global", 0, 0);
    }
    let before = s.snapshot().unwrap();
    let saved = persistence::encode_documents(before.clone()).unwrap();
    apply(&mut s, SET, json!({"show":true}));
    let after = s.snapshot().unwrap();
    assert_eq!(after.page_reference_settings(), Some(Settings { limit: DEFAULT_LIMIT }));
    assert!(Arc::ptr_eq(&before.sheets, &after.sheets));
    assert!(Arc::ptr_eq(&before.page_references(), &after.page_references()));
    let shown = persistence::encode_documents(after).unwrap();
    let changed: Vec<_> = shown.iter().filter(|(path, bytes)| saved.get(*path) != Some(bytes)).map(|(path, _)| path.as_str()).collect();
    assert_eq!(changed, [persistence::ENTRY_POINT]);
    let entry: Value = serde_json::from_slice(&shown[persistence::ENTRY_POINT]).unwrap();
    assert_eq!((&entry["format"], &entry["page_references"]), (&json!("pcbcraft-project/78"), &json!({"limit":5})));
    let reopened = persistence::decode_documents(&shown).unwrap();
    assert_eq!(reopened.page_reference_settings(), Some(Settings { limit: 5 }));
    assert_eq!(persistence::encode_documents(reopened).unwrap(), shown);

    let revision = s.revision();
    apply(&mut s, SET, json!({"show":true}));
    assert_eq!(s.revision(), revision, "the current choice is kept");
    apply(&mut s, SET, json!({"show":true,"limit":2}));
    apply(&mut s, SET, json!({"show":false}));
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), saved);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project().unwrap().page_reference_settings(), Some(Settings { limit: 2 }));
    for refused in [json!({"show":true,"limit":0}), json!({"show":true,"limit":21}), json!({"show":false,"limit":3})] {
        let mut params = refused;
        params["expected_revision"] = json!(s.revision());
        assert!(s.apply(SET, &params).is_err(), "{params}");
    }
}

/// Page references and alternate parts are saved together, and turning the references off returns
/// to the format of alternate parts.
#[test]
fn references_are_saved_with_alternate_parts() {
    let (mut s, _) = project(1);
    apply(&mut s, crate::PLACE_RESISTOR, json!({"x_nm":0,"y_nm":0}));
    let component = s.inspect()["project"]["components"][0]["id"].clone();
    let alternates = json!([{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED"}]);
    apply(&mut s, crate::part_instances::SET_FIELDS, json!({"edits":[{"component":component,"alternates":alternates}]}));
    let saved = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    apply(&mut s, SET, json!({"show":true}));

    let shown = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&shown[persistence::ENTRY_POINT]).unwrap();
    assert_eq!((&entry["format"], &entry["components"][0]["alternates"]), (&json!("pcbcraft-project/78"), &alternates));
    let reopened = persistence::decode_documents(&shown).unwrap();
    assert_eq!(persistence::encode_documents(reopened).unwrap(), shown);

    apply(&mut s, SET, json!({"show":false}));
    assert_eq!(persistence::encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// A file with the setting in an older format, or without it in the new one, is refused.
#[test]
fn stored_settings_match_the_project_format() {
    let (mut s, _) = project(1);
    apply(&mut s, SET, json!({"show":true,"limit":7}));
    let shown = persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let edited = |edit: &dyn Fn(&mut Value)| {
        let mut documents = shown.clone();
        let mut entry: Value = serde_json::from_slice(&documents[persistence::ENTRY_POINT]).unwrap();
        edit(&mut entry);
        documents.insert(persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        persistence::decode_documents(&documents).unwrap_err()
    };
    assert!(edited(&|entry| entry["format"] = json!("pcbcraft-project/73")).contains("page_references not allowed"));
    assert!(edited(&|entry| entry["page_references"]["limit"] = json!(0)).contains("1 to 20"));
    let missing = edited(&|entry| {
        entry.as_object_mut().unwrap().remove("page_references");
    });
    assert!(missing.contains("requires page_references"), "{missing}");
}

/// The query names each label with its places, whether or not the references are shown.
#[test]
fn the_query_lists_labels_and_places() {
    let (mut s, pages) = project(2);
    for sheet in &pages {
        label(&mut s, *sheet, "CLK", "global", 0, 0);
    }
    let revision = s.revision();
    let reply = s.execute(LIST, &json!({"sheet":pages[0].id()})).unwrap();
    assert_eq!(reply["revision"], json!(revision));
    let references = &reply["page_references"];
    assert_eq!((&references["shown"], &references["limit"]), (&json!(false), &json!(DEFAULT_LIMIT)));
    let labels = references["labels"].as_array().unwrap();
    assert_eq!(labels.len(), 1);
    assert_eq!((&labels[0]["kind"], &labels[0]["name"], &labels[0]["more"]), (&json!("global_label"), &json!("CLK"), &json!(0)));
    assert_eq!(labels[0]["places"], json!([{"sheet":pages[1].id(),"page":2,"zone":"C4"}]));
    assert_eq!(s.revision(), revision);
}

/// A copied label carries no project setting, so the clipboard text is the same either way.
#[test]
fn copying_leaves_the_setting_behind() {
    let (mut s, pages) = project(2);
    let WireEndpoint::NetLabel(id) = label(&mut s, pages[0], "CLK", "global", 0, 0) else { panic!("a net label") };
    let copy = |s: &mut Session| {
        let items = json!({"symbols":[],"wires":[],"net_labels":[format!("net-label-{id}")]});
        let revision = s.revision();
        s.execute(crate::clipboard::COPY, &json!({"sheet":pages[0].id(),"items":items,"expected_revision":revision})).unwrap()["clipboard"].clone()
    };
    let plain = copy(&mut s);
    apply(&mut s, SET, json!({"show":true}));
    assert_eq!(copy(&mut s), plain);
}
