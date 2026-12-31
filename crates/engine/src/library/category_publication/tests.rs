//! Category creation and revision through `library.prepare_category_publication` (#2138).
use crate::{
    Session,
    library::{
        parts::{Category, Field, FieldType, PartDefinition, Quantity, tolerance::TOLERANCE},
        sources::{self, Documents, PREPARE_CATEGORY_PUBLICATION},
    },
};
use serde_json::{Value, json};

const RESISTANCE: &str = "pcbcraft:resistance";

/// The example resistor category without its tolerance field, as a user's older library has it.
fn resistor_without_tolerance() -> Category {
    let mut category = Category::read(include_str!("../../../../../examples/native-parts/categories/resistor.json")).unwrap();
    category.fields.remove(TOLERANCE);
    category
}

/// The standard tolerance field declaration.
fn tolerance_field() -> Field {
    Field { name: "Tolerance".into(), value_type: FieldType::Quantity { quantity: Quantity::Ratio, unit: "1".into() } }
}

/// Destination documents of the example library: the resistor symbol, footprint, the category
/// without tolerance (revision 1) and the generic resistor part that pins it.
fn documents() -> Documents {
    Documents::from([
        ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../../examples/native-parts/symbols/resistor.json").into()),
        ("footprints/resistor-0603.json".into(), include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ("categories/resistor.json".into(), resistor_without_tolerance().encode().unwrap()),
        ("parts/resistor.json".into(), include_str!("../../../../../examples/native-parts/parts/resistor.json").into()),
    ])
}

/// Run the preparation command in a fresh session.
fn prepare(category: &Category, documents: &Documents, base: Option<u32>) -> Result<Value, String> {
    let mut params = json!({"category":category,"documents":documents});
    if let Some(base) = base {
        params["base_revision"] = json!(base);
    }
    Session::default().execute(PREPARE_CATEGORY_PUBLICATION, &params).map_err(|error| error.to_string())
}

/// The resistor category with the standard tolerance field added.
fn with_tolerance() -> Category {
    let mut category = resistor_without_tolerance();
    category.fields.insert(TOLERANCE.into(), tolerance_field());
    category
}

/// A new category gets revision 1 in the destination library, a readable file name, every field
/// listed as added and no dependents. A draft from the `user` library is rebound.
#[test]
fn a_new_category_is_published_as_revision_one() {
    let mut category = with_tolerance();
    category.library = "user".into();
    category.id = "capacitor".into();
    category.name = "Capacitor".into();
    category.revision = 7;
    category.fields.remove(RESISTANCE);
    category.fields.insert(
        "pcbcraft:capacitance".into(),
        Field { name: "Capacitance".into(), value_type: FieldType::Quantity { quantity: Quantity::Capacitance, unit: "F".into() } },
    );
    let prepared = prepare(&category, &documents(), None).unwrap();
    assert_eq!(prepared["saved"], false);
    assert_eq!(prepared["revision"], 1);
    assert_eq!(prepared["base"], Value::Null);
    assert_eq!(prepared["record"]["library"], "parts-demo");
    assert_eq!(prepared["record"]["revision"], 1);
    assert_eq!(prepared["dependents"], json!([]));
    let changes = prepared["fields"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert!(changes.iter().all(|change| change["change"] == "added"));
    let documents = prepared["documents"].as_object().unwrap();
    assert_eq!(documents.keys().collect::<Vec<_>>(), ["categories/capacitor-r1.json"]);
    let published = Category::read(documents["categories/capacitor-r1.json"].as_str().unwrap()).unwrap();
    assert_eq!(published.reference().revision, 1);
    assert_eq!(published.fields.len(), 3);
}

/// Adding `pcbcraft:tolerance` to a resistor category gives revision 2 beside revision 1. The review
/// lists only the added field and names the part that pins revision 1, which is left unchanged.
#[test]
fn revising_a_resistor_category_adds_tolerance() {
    let documents = documents();
    let prepared = prepare(&with_tolerance(), &documents, Some(1)).unwrap();
    assert_eq!(prepared["revision"], 2);
    assert_eq!(prepared["base"], json!({"library":"parts-demo","id":"resistor","revision":1}));
    assert_eq!(prepared["fields"], json!([{"change":"added","field":TOLERANCE,"after":tolerance_field()}]));
    assert_eq!(prepared["dependents"], json!([{"library":"parts-demo","id":"resistor","revision":1,"name":"Generic resistor"}]));
    let written = prepared["documents"].as_object().unwrap();
    assert_eq!(written.keys().collect::<Vec<_>>(), ["categories/resistor-r2.json"]);
    assert!(!written.contains_key("parts/resistor.json"), "a dependent part must not be rewritten");
    let category = Category::read(written["categories/resistor-r2.json"].as_str().unwrap()).unwrap();
    assert_eq!(category.revision, 2);
    assert_eq!(category.fields[TOLERANCE], tolerance_field());
}

/// A base older than the latest revision, a missing base for an existing category and a base for
/// a category that doesn't exist are all refused.
#[test]
fn stale_or_missing_bases_are_refused() {
    let mut documents = documents();
    let second = prepare(&with_tolerance(), &documents, Some(1)).unwrap();
    documents.extend(serde_json::from_value::<Documents>(second["documents"].clone()).unwrap());
    let mut renamed = with_tolerance();
    renamed.name = "Fixed resistor".into();
    let stale = prepare(&renamed, &documents, Some(1)).unwrap_err();
    assert!(stale.contains("Revision 2 of category parts-demo/resistor is available"), "{stale}");
    let missing = prepare(&renamed, &documents, None).unwrap_err();
    assert!(missing.contains("already exists at revision 2"), "{missing}");
    let ahead = prepare(&renamed, &documents, Some(3)).unwrap_err();
    assert!(ahead.contains("has no revision 3"), "{ahead}");
    assert_eq!(prepare(&renamed, &documents, Some(2)).unwrap()["revision"], 3);
    let mut new = renamed;
    new.id = "fixed-resistor".into();
    assert!(prepare(&new, &documents, Some(1)).unwrap_err().contains("has no revision 1"));
}

/// Field IDs follow the namespaced ID rules, the standard tolerance field keeps its ratio type,
/// and a draft equal to its base is not published again.
#[test]
fn invalid_fields_and_unchanged_drafts_are_refused() {
    let documents = documents();
    let mut unnamespaced = with_tolerance();
    let field = unnamespaced.fields.remove(TOLERANCE).unwrap();
    unnamespaced.fields.insert("tolerance".into(), field);
    let error = prepare(&unnamespaced, &documents, Some(1)).unwrap_err();
    assert!(error.contains("Invalid namespaced category field \"tolerance\""), "{error}");

    let mut percent = with_tolerance();
    percent.fields.insert(TOLERANCE.into(), Field { name: "Tolerance".into(), value_type: FieldType::Text {} });
    let error = prepare(&percent, &documents, Some(1)).unwrap_err();
    assert!(error.contains("standard tolerance field"), "{error}");

    let error = prepare(&resistor_without_tolerance(), &documents, Some(1)).unwrap_err();
    assert!(error.contains("already has this content"), "{error}");
}

/// Retyping a field the dependent part uses is refused and names that part; so is removing it.
#[test]
fn retyping_or_removing_a_used_field_names_the_dependent_part() {
    let documents = documents();
    let mut retyped = with_tolerance();
    retyped.fields.insert(
        RESISTANCE.into(),
        Field { name: "Resistance".into(), value_type: FieldType::Quantity { quantity: Quantity::Voltage, unit: "V".into() } },
    );
    let error = prepare(&retyped, &documents, Some(1)).unwrap_err();
    assert!(error.contains("Field pcbcraft:resistance is a resistance quantity in Ohm"), "{error}");
    assert!(error.contains("Parts that use it: parts-demo/resistor r1."), "{error}");

    let mut removed = with_tolerance();
    removed.fields.remove(RESISTANCE);
    let error = prepare(&removed, &documents, Some(1)).unwrap_err();
    assert!(error.contains("would invalidate records that use parts-demo/resistor r1"), "{error}");
    assert!(error.contains("Part parts-demo/resistor r1:"), "{error}");
}

/// Preparing the same revision twice gives identical bytes, which read back and re-encode unchanged.
#[test]
fn publication_bytes_are_deterministic() {
    let documents = documents();
    let first = prepare(&with_tolerance(), &documents, Some(1)).unwrap();
    let second = prepare(&with_tolerance(), &documents, Some(1)).unwrap();
    assert_eq!(first["documents"], second["documents"]);
    let text = first["documents"]["categories/resistor-r2.json"].as_str().unwrap();
    assert_eq!(Category::read(text).unwrap().encode().unwrap(), text);
}

/// Once revision 2 is published, a part revision can pin it with a fixed 1% tolerance; against
/// revision 1, which lacks the field, the same value is refused.
#[test]
fn a_part_revision_can_fix_a_tolerance_on_the_new_category_revision() {
    let mut documents = documents();
    let prepared = prepare(&with_tolerance(), &documents, Some(1)).unwrap();
    documents.extend(serde_json::from_value::<Documents>(prepared["documents"].clone()).unwrap());
    let mut session = Session::default();
    let listed = session.execute(sources::LOAD, &json!({"source":"parts-demo","documents":documents})).unwrap();
    let source = listed.as_array().unwrap().iter().find(|source| source["source"] == "parts-demo").unwrap();
    assert_eq!(source["problems"], json!([]));

    let mut part: PartDefinition = serde_json::from_str(include_str!("../../../../../examples/native-parts/parts/resistor.json")).unwrap();
    part.fixed_parameters.insert(TOLERANCE.into(), serde_json::from_value(json!({"type":"quantity","value":"0.01","unit":"1"})).unwrap());
    let params = |part: &PartDefinition| json!({"record":part,"documents":documents,"base_revision":1});
    let error = session.execute(sources::PREPARE_PART_PUBLICATION, &params(&part)).unwrap_err().to_string();
    assert!(error.contains(TOLERANCE), "{error}");

    if let Some(binding) = part.category.as_mut() {
        binding.definition.revision = 2;
    }
    let published = session.execute(sources::PREPARE_PART_PUBLICATION, &params(&part)).unwrap();
    assert_eq!(published["record"]["revision"], 2);
    assert_eq!(published["record"]["category"]["definition"]["revision"], 2);
    assert_eq!(published["record"]["fixed_parameters"][TOLERANCE], json!({"type":"quantity","value":"0.01","unit":"1"}));
}
