//! Two loaded native candidates compare through the shared read command (#311): exact canonical
//! values, package facts, unknown missing values and typed requirement findings.
use crate::{
    Session,
    authoring::publishing::new_library,
    library::{
        parts::{CATEGORY_FORMAT, Category, CategoryBinding, Field, FieldType, Package, Quantity, Reference},
        sources::{self, Documents},
    },
    part_authoring::Record as Draft,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LIBRARY: &str = "compare-test";
const LICENSE: &str = "MIT OR Apache-2.0";
const CAPACITANCE: &str = "fixture:capacitance";
const VOLTAGE: &str = "fixture:voltage-rating";
const COMPARE: &str = "library.compare_parts";

/// A synthetic capacitor category with one capacitance and one voltage-rating field.
fn category() -> Category {
    let field = |name: &str, quantity, unit: &str| Field { name: name.into(), value_type: FieldType::Quantity { quantity, unit: unit.into() } };
    Category {
        format: CATEGORY_FORMAT.into(),
        library: LIBRARY.into(),
        id: "capacitor".into(),
        revision: 1,
        name: "Synthetic capacitor".into(),
        license: LICENSE.into(),
        fields: BTreeMap::from([
            (CAPACITANCE.into(), field("Capacitance", Quantity::Capacitance, "F")),
            (VOLTAGE.into(), field("Voltage rating", Quantity::Voltage, "V")),
        ]),
    }
}

/// Load production-encoded documents through the ordinary source command.
fn load(session: &mut Session, documents: &Documents) {
    let listed = session.execute(sources::LOAD, &json!({"source":LIBRARY,"documents":documents})).unwrap();
    let source = listed.as_array().unwrap().iter().find(|source| source["source"] == LIBRARY).unwrap();
    assert_eq!(source["problems"], json!([]));
}

/// Publish one draft through the shared preparation command and add its documents.
fn publish(session: &mut Session, documents: &mut Documents, draft: &Draft) {
    let prepared = session.execute(sources::PREPARE_PART_PUBLICATION, &json!({"record":draft,"documents":documents})).unwrap();
    documents.extend(serde_json::from_value::<Documents>(prepared["documents"].clone()).unwrap());
    load(session, documents);
}

/// A session with one generic capacitor and three orderables typed from user input text:
/// `cap-50v` (0.1 µF, 50 V), `cap-16v` (100 nF, 16000 mV) and `cap-unrated` (100 nF, no rating).
fn session() -> Session {
    let mut session = Session::default();
    let category = category();
    let mut documents = Documents::from([
        ("library.json".into(), new_library(LIBRARY, "Synthetic comparison test", LICENSE).unwrap()),
        ("categories/capacitor.json".into(), category.encode().unwrap()),
    ]);
    load(&mut session, &documents);
    let mut generic = Draft::new_part(Reference { library: "basic-components".into(), id: "capacitor".into(), revision: 3 }).unwrap();
    let Draft::Part(part) = &mut generic else { panic!("expected generic draft") };
    part.id = "capacitor".into();
    part.name = "Synthetic capacitor".into();
    part.category = Some(CategoryBinding { definition: category.reference(), primary_value: Some(CAPACITANCE.into()) });
    part.packages.insert(
        "test".into(),
        Package {
            model: None,
            name: "Synthetic test package".into(),
            footprint: Reference { library: "basic-components".into(), id: "capacitor-0603".into(), revision: 4 },
            mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
            unconnected_pads: Vec::new(),
        },
    );
    publish(&mut session, &mut documents, &generic);
    let part = Reference { library: LIBRARY.into(), id: "capacitor".into(), revision: 1 };
    for (id, capacitance, voltage) in [("cap-50v", "0.1 µF", Some("50 V")), ("cap-16v", "100 nF", Some("16000 mV")), ("cap-unrated", "100 nF", None)]
    {
        let mut orderable = Draft::new_orderable(session.libraries(), part.clone()).unwrap();
        let Draft::Orderable(record) = &mut orderable else { panic!("expected manufacturer draft") };
        record.id = id.into();
        record.manufacturer = "Synthetic test manufacturer".into();
        record.mpn = id.to_uppercase();
        record.specifications.insert(CAPACITANCE.into(), category.fields[CAPACITANCE].parse_input(capacitance).unwrap());
        if let Some(voltage) = voltage {
            record.specifications.insert(VOLTAGE.into(), category.fields[VOLTAGE].parse_input(voltage).unwrap());
        }
        publish(&mut session, &mut documents, &orderable);
    }
    session
}

/// One manufacturer-part candidate address.
fn orderable(id: &str) -> Value {
    json!({"kind":"manufacturer_part","library":LIBRARY,"id":id,"revision":1})
}

/// Requirements: at least 25 V and exactly 100 nF, both typed through the category's own parser.
fn requirements() -> Value {
    let category = category();
    json!({
        VOLTAGE: {"operator":"at_least","value":category.fields[VOLTAGE].parse_input("25 V").unwrap()},
        CAPACITANCE: {"operator":"exact","value":category.fields[CAPACITANCE].parse_input("100n").unwrap()},
    })
}

/// Equivalent units agree, an insufficient rating fails and the reply keeps one fixed shape.
#[test]
fn equivalent_values_agree_and_an_insufficient_rating_fails() {
    let mut session = session();
    let reply = session.execute(COMPARE, &json!({"candidates":[orderable("cap-50v"),orderable("cap-16v")],"requirements":requirements()})).unwrap();
    let farads = json!({"type":"quantity","value":"0.0000001","unit":"F"});
    assert_eq!(
        reply["fields"],
        json!([
            {"field":CAPACITANCE,"name":"Capacitance","values":[farads,farads],"same":true,
             "requirement":{"operator":"exact","value":farads},"results":["pass","pass"]},
            {"field":VOLTAGE,"name":"Voltage rating",
             "values":[{"type":"quantity","value":"50","unit":"V"},{"type":"quantity","value":"16","unit":"V"}],"same":false,
             "requirement":{"operator":"at_least","value":{"type":"quantity","value":"25","unit":"V"}},"results":["pass","fail"]},
        ])
    );
    let candidate = &reply["candidates"][1];
    assert_eq!(candidate["candidate"], orderable("cap-16v"));
    assert_eq!(candidate["part"], json!({"library":LIBRARY,"id":"capacitor","revision":1}));
    assert_eq!((&candidate["manufacturer"], &candidate["mpn"]), (&json!("Synthetic test manufacturer"), &json!("CAP-16V")));
    assert_eq!(
        candidate["packages"],
        json!([{"id":"test","name":"Synthetic test package","footprint":{"library":"basic-components","id":"capacitor-0603","revision":4}}])
    );
    assert_eq!(reply["candidates"].as_array().unwrap().iter().map(|c| c["suitability"].clone()).collect::<Vec<_>>(), [json!("pass"), json!("fail")]);
    assert_eq!(reply["category"], json!({"library":LIBRARY,"id":"capacitor","revision":1}));
}

/// A missing rating stays unknown: it never satisfies a requirement and never equals a value.
#[test]
fn a_missing_rating_stays_unknown() {
    let mut session = session();
    let reply =
        session.execute(COMPARE, &json!({"candidates":[orderable("cap-50v"),orderable("cap-unrated")],"requirements":requirements()})).unwrap();
    let voltage = &reply["fields"][1];
    assert_eq!(voltage["values"], json!([{"type":"quantity","value":"50","unit":"V"}, null]));
    assert_eq!((&voltage["same"], &voltage["results"]), (&Value::Null, &json!(["pass", "unknown"])));
    assert_eq!(reply["candidates"][1]["suitability"], "unknown");
    // A generic part's own fixed values are its facts; it has none, and lists every package.
    let generic = json!({"kind":"part","library":LIBRARY,"id":"capacitor","revision":1});
    let reply = session.execute(COMPARE, &json!({"candidates":[generic,orderable("cap-16v")]})).unwrap();
    let first = &reply["candidates"][0];
    assert_eq!((&first["manufacturer"], &first["mpn"], &first["suitability"]), (&Value::Null, &Value::Null, &Value::Null));
    assert_eq!(first["packages"][0]["id"], "test");
    assert_eq!(reply["fields"][0]["values"][0], Value::Null);
    assert_eq!((&reply["fields"][0]["requirement"], &reply["fields"][0]["results"]), (&Value::Null, &Value::Null));
}

/// Different categories, foreign fields and wrong units are refused instead of guessed.
#[test]
fn incomparable_candidates_and_requirements_are_refused() {
    let mut session = session();
    let documents: Documents = [
        ("library.json", include_str!("../../../../examples/native-parts/library.json")),
        ("symbols/resistor.json", include_str!("../../../../examples/native-parts/symbols/resistor.json")),
        ("footprints/resistor-0603.json", include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")),
        ("categories/resistor.json", include_str!("../../../../examples/native-parts/categories/resistor.json")),
        ("parts/resistor.json", include_str!("../../../../examples/native-parts/parts/resistor.json")),
        ("manufacturer-parts/test-resistor-100m.json", include_str!("../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text.into()))
    .collect();
    session.execute(sources::LOAD, &json!({"source":"demo","documents":documents})).unwrap();
    let resistor = json!({"kind":"manufacturer_part","library":"parts-demo","id":"test-resistor-100m","revision":1});
    let error = session.execute(COMPARE, &json!({"candidates":[orderable("cap-50v"),resistor]})).unwrap_err();
    assert!(error.to_string().contains("share one category"), "{error}");
    let pair = json!([orderable("cap-50v"), orderable("cap-16v")]);
    let foreign = json!({"pcbcraft:resistance":{"operator":"exact","value":{"type":"quantity","value":"1","unit":"Ohm"}}});
    let error = session.execute(COMPARE, &json!({"candidates":pair,"requirements":foreign})).unwrap_err();
    assert!(error.to_string().contains("pcbcraft:resistance"), "{error}");
    let amps = json!({VOLTAGE:{"operator":"at_least","value":{"type":"quantity","value":"1","unit":"A"}}});
    let error = session.execute(COMPARE, &json!({"candidates":pair,"requirements":amps})).unwrap_err();
    assert!(error.to_string().contains("Expected unit V"), "{error}");
    let missing = json!([orderable("cap-50v"), orderable("cap-none")]);
    assert!(session.execute(COMPARE, &json!({"candidates":missing})).is_err());
}

/// Two parts without a category do not belong to one category: the comparison is refused, not empty.
#[test]
fn candidates_without_a_category_are_refused() {
    let mut session = Session::default();
    let mut documents = Documents::from([("library.json".into(), new_library(LIBRARY, "Synthetic uncategorised parts", LICENSE).unwrap())]);
    load(&mut session, &documents);
    for id in ["plain-a", "plain-b"] {
        let mut draft = Draft::new_part(Reference { library: "basic-components".into(), id: "capacitor".into(), revision: 3 }).unwrap();
        let Draft::Part(part) = &mut draft else { panic!("expected generic draft") };
        part.id = id.into();
        part.name = id.into();
        part.packages.insert(
            "test".into(),
            Package {
                model: None,
                name: "Synthetic test package".into(),
                footprint: Reference { library: "basic-components".into(), id: "capacitor-0603".into(), revision: 4 },
                mapping: BTreeMap::from([("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])]),
                unconnected_pads: Vec::new(),
            },
        );
        publish(&mut session, &mut documents, &draft);
    }
    let plain = |id: &str| json!({"kind":"part","library":LIBRARY,"id":id,"revision":1});
    let error = session.execute(COMPARE, &json!({"candidates":[plain("plain-a"),plain("plain-b")]})).unwrap_err();
    assert!(error.to_string().contains("category"), "{error}");
}

/// A field required only to be present passes with any value and stays unknown when missing,
/// so an unrated capacitor is never suitable while a rating is required.
#[test]
fn a_presence_requirement_keeps_a_missing_rating_unknown() {
    let mut session = session();
    let capacitance = json!({CAPACITANCE: requirements()[CAPACITANCE].clone()});
    let pair = json!([orderable("cap-50v"), orderable("cap-unrated")]);
    let reply = session.execute(COMPARE, &json!({"candidates":pair,"requirements":capacitance,"present":[VOLTAGE]})).unwrap();
    assert_eq!(reply["fields"][0]["results"], json!(["pass", "pass"]));
    let voltage = &reply["fields"][1];
    assert_eq!((&voltage["requirement"], &voltage["results"]), (&Value::Null, &json!(["pass", "unknown"])));
    assert_eq!(reply["candidates"][1]["suitability"], "unknown");
    let reply = session.execute(COMPARE, &json!({"candidates":pair,"present":[VOLTAGE]})).unwrap();
    assert_eq!(
        reply["candidates"].as_array().unwrap().iter().map(|c| c["suitability"].clone()).collect::<Vec<_>>(),
        [json!("pass"), json!("unknown")]
    );
    let error = session.execute(COMPARE, &json!({"candidates":pair,"present":["pcbcraft:resistance"]})).unwrap_err();
    assert!(error.to_string().contains("pcbcraft:resistance"), "{error}");
}
