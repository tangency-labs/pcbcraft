use super::*;
use crate::{
    Session,
    net_classes::{self, FORMAT, THERMAL_FORMAT, Thermal, ThermalSetting},
    persistence::{Documents, ENTRY_POINT, decode_documents, encode_documents},
};
use serde_json::{Value, json};

/// Author through the same revision-checked command path the editors use.
fn apply(session: &mut Session, command: &str, mut args: Value) -> Result<(), crate::CommandError> {
    args["expected_revision"] = json!(session.revision());
    session.apply(command, &args).map(|_| ())
}

/// A schematic-only project; classes need no board.
fn schematic_project() -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":false})).unwrap();
    session
}

/// Create a class and return its stable ID, found by its unique test name.
fn class(session: &mut Session, name: &str, thermal: Value) -> Uuid {
    apply(session, net_classes::CREATE, json!({"name":name,"rules":{},"thermal":thermal})).unwrap();
    session.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

fn document(docs: &Documents, path: &str) -> Value {
    serde_json::from_slice(&docs[path]).unwrap()
}

/// Change one encoded document to check a named refusal, not merely that decoding failed.
fn refused(docs: &Documents, change: impl FnOnce(&mut Value), reason: &str) {
    let mut value = document(docs, ENTRY_POINT);
    change(&mut value);
    let mut altered = docs.clone();
    altered.insert(ENTRY_POINT.into(), serde_json::to_vec(&value).unwrap());
    let error = decode_documents(&altered).unwrap_err();
    assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
}

/// Classes on one net are resolved one setting at a time: equal values agree, different values
/// leave that setting without a value and list it as a conflict, and the other settings still apply.
#[test]
fn equal_precedence_classes_agree_or_conflict_per_setting() {
    let mut s = schematic_project();
    let quiet = class(&mut s, "Quiet", json!({}));
    let relief = class(&mut s, "Relief", json!({"connection":"thermal","thermal_gap_nm":400_000}));
    let same = class(&mut s, "Same", json!({"connection":"thermal","spoke_width_nm":250_000}));
    let solid = class(&mut s, "Solid", json!({"connection":"solid","thermal_gap_nm":400_000}));
    let p = s.project().unwrap();

    assert!(p.resolve_class_thermal(&[quiet]).unwrap().is_empty());
    let agreed = p.resolve_class_thermal(&[relief, same, quiet]).unwrap();
    assert_eq!(agreed.values, Thermal { connection: Some(Connection::Thermal), thermal_gap_nm: Some(400_000), spoke_width_nm: Some(250_000) });
    assert!(agreed.conflicts.is_empty());
    assert_eq!(agreed.contributions.len(), 2, "classes without thermal settings contribute nothing");
    assert_eq!(agreed.sources(ThermalSetting::SpokeWidthNm).map(|c| c.rule).collect::<Vec<_>>(), vec![same]);

    // Classes have no order among themselves: a disagreement has no winner in either order.
    for set in [[relief, solid], [solid, relief]] {
        let contested = p.resolve_class_thermal(&set).unwrap();
        assert_eq!(contested.values.connection, None);
        assert_eq!(contested.values.thermal_gap_nm, Some(400_000));
        assert_eq!(contested.conflicts, vec![ThermalSetting::Connection]);
    }
    assert!(p.resolve_class_thermal(&[Uuid::from_u128(7)]).is_err(), "unknown classes are errors");

    // The dimensional resolver carries the same thermal result, and omits it when empty.
    let resolved = s.execute(net_classes::RESOLVE, &json!({"classes":[relief, solid]})).unwrap();
    assert_eq!(resolved["resolution"]["thermal"]["conflicts"], json!(["connection"]));
    let plain = s.execute(net_classes::RESOLVE, &json!({"classes":[quiet]})).unwrap();
    assert!(plain["resolution"].get("thermal").is_none(), "{plain}");
}

/// An update without `thermal` keeps the saved settings, an empty object clears them, and a bad
/// value is refused without changing the class.
#[test]
fn update_keeps_omitted_thermal_clears_an_empty_object_and_refuses_bad_values() {
    let mut s = schematic_project();
    let id = class(&mut s, "Power", json!({"connection":"solid"}));
    let thermal = |s: &Session| s.project().unwrap().net_classes().get(id).unwrap().thermal;

    // A client that knows only dimensional rules keeps the thermal settings.
    apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{"clearance_nm":300_000}})).unwrap();
    assert_eq!(thermal(&s).connection, Some(Connection::Solid));

    // An unchanged complete update publishes nothing.
    let revision = s.revision();
    apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{"clearance_nm":300_000},"thermal":{"connection":"solid"}})).unwrap();
    assert_eq!(s.revision(), revision);

    for bad in [
        json!([]),
        json!({"thermal_gap_nm":0}),
        json!({"spoke_width_nm":10_000_001}),
        json!({"connection":"thermal_through_hole"}),
        json!({"spoke_angle_mdeg":45_000}),
        json!({"connection":null}),
    ] {
        let result = apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{},"thermal":bad}));
        assert!(result.is_err(), "{bad}");
        assert_eq!(s.revision(), revision);
    }

    apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{"clearance_nm":300_000},"thermal":{}})).unwrap();
    assert!(thermal(&s).is_empty());
    assert_eq!(s.project().unwrap().net_classes().format, FORMAT);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(thermal(&s).connection, Some(Connection::Solid));
    assert_eq!(s.project().unwrap().net_classes().format, THERMAL_FORMAT);
    s.apply("edit.redo", &Value::Null).unwrap();
    assert!(thermal(&s).is_empty());
}

/// Thermal settings select project/75 and catalog format 2 only while a class has them. Saves
/// without them keep their project header and format 1, reopening and saving again is a zero diff,
/// and the reader rejects project/87 as newer than its /86 ceiling before parsing the unknown class field.
#[test]
fn thermal_settings_select_catalog_format_two_and_round_trip() {
    let mut s = schematic_project();
    let id = class(&mut s, "Power", json!({}));
    let plain = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&plain, ENTRY_POINT)["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    assert_eq!(document(&plain, ENTRY_POINT)["net_classes"]["format"], FORMAT);

    apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{},"thermal":{"connection":"thermal","spoke_width_nm":250_000}}))
        .unwrap();
    let thermal = encode_documents(s.snapshot().unwrap()).unwrap();
    let entry = document(&thermal, ENTRY_POINT);
    assert_eq!(entry["format"], "pcbcraft-project/75");
    assert_eq!(entry["net_classes"]["format"], THERMAL_FORMAT);
    assert_eq!(entry["net_classes"]["definitions"][0]["thermal"], json!({"connection":"thermal","spoke_width_nm":250_000}));
    assert_eq!(encode_documents(decode_documents(&thermal).unwrap()).unwrap(), thermal);
    let packed = crate::persistence::encode_packed(s.snapshot().unwrap()).unwrap();
    assert_eq!(crate::persistence::decode_packed(&packed).unwrap().documents, thermal);

    refused(&thermal, |v| v["net_classes"]["format"] = json!(FORMAT), "Class thermal settings require pcbcraft-net-classes/2");
    refused(&plain, |v| v["net_classes"]["format"] = json!(THERMAL_FORMAT), "requires class thermal settings");
    refused(&thermal, |v| v["net_classes"]["definitions"][0]["thermal"] = json!({}), "requires class thermal settings");
    refused(&thermal, |v| v["net_classes"]["definitions"][0]["thermal"]["spoke_width_nm"] = json!(1), "spoke_width_nm must be");
    refused(&thermal, |v| v["net_classes"]["definitions"][0]["thermal"]["spoke_angle_mdeg"] = json!(0), "unknown field");
    for earlier in ["pcbcraft-project/68", "pcbcraft-project/73"] {
        refused(&thermal, |v| v["format"] = json!(earlier), "Class thermal settings require pcbcraft-project/75");
    }
    refused(&plain, |v| v["format"] = json!("pcbcraft-project/75"), "that format requires them");
    // How a reader that knows neither the project format nor the class field reports the file.
    let unknown = |v: &mut Value| {
        v["format"] = json!("pcbcraft-project/87");
        v["net_classes"]["definitions"][0]["thermal_of_the_future"] = json!({});
    };
    refused(&thermal, unknown, "saved by a newer PCBCraft in format pcbcraft-project/87; this version reads formats up to pcbcraft-project/86");

    // Clearing returns to format 1; the definition differs from `plain` only in its revision.
    apply(&mut s, net_classes::UPDATE, json!({"class":id,"name":"Power","rules":{},"thermal":{}})).unwrap();
    let cleared = encode_documents(s.snapshot().unwrap()).unwrap();
    let mut expected = document(&plain, ENTRY_POINT);
    expected["net_classes"]["definitions"][0]["revision"] = json!(3);
    assert_eq!(document(&cleared, ENTRY_POINT)["net_classes"], expected["net_classes"]);
    assert_eq!(document(&cleared, ENTRY_POINT)["format"], crate::persistence::CURRENT_PROJECT_FORMAT);
    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), thermal);
}

/// A net without classes, or a project without class thermal settings, keeps the zone's own
/// settings with zone sources and no resolution work.
#[test]
fn zones_without_class_intent_report_their_own_settings() {
    let s = crate::board::fill::tests::fixture(Connection::Solid, 0);
    let project = s.project().unwrap();
    let zone = &project.board.zones[0];
    let thermal = project.zone_thermal(zone).unwrap();
    assert_eq!((thermal.connection, thermal.thermal_gap_nm, thermal.spoke_width_nm), (Connection::Solid, 300_000, 300_000));
    assert!(!thermal.class_involved());
    assert_eq!(thermal.options(&zone.options), zone.options);
    let inspected = project.inspect_zones();
    assert_eq!(inspected[0]["effective_thermal"]["sources"]["connection"], json!({"kind":"zone"}));
    assert!(inspected[0]["effective_thermal"].get("resolution").is_none());
}

/// A merged net can bind one class once per origin. Repeated bindings count once, so they never
/// reach the resolver's limit on explicit class IDs.
#[test]
fn repeated_class_bindings_of_a_merged_net_count_once() {
    let mut s = crate::board::fill::tests::fixture(Connection::Solid, 0);
    let id = class(&mut s, "Relief", json!({"connection":"thermal"}));
    let mut project = s.project().unwrap().clone();
    let zone = project.board.zones[0].clone();
    let registry = std::sync::Arc::make_mut(&mut project.net_registry);
    let record = std::sync::Arc::make_mut(&mut registry.records).iter_mut().find(|record| record.id == zone.net).unwrap();
    record.class_bindings = (1..=300).map(|origin| crate::nets::ClassBinding { class: id, origin: Uuid::from_u128(origin) }).collect();
    let thermal = project.zone_thermal(&zone).unwrap();
    assert_eq!(thermal.connection, Connection::Thermal);
    assert_eq!(thermal.sources.connection, Source::Class { classes: vec![id] });
}

/// A project with class thermal settings and a Simulation setup says in its header that
/// `simulation.json` is its own. Without a setup it claims no such file, and the flag, the file
/// and the format must agree.
#[test]
fn thermal_settings_keep_a_simulation_setup() {
    use crate::persistence::{SIMULATION_SETUP_PATH, project_owns_simulation_setup};
    let mut s = schematic_project();
    class(&mut s, "Power", json!({"connection":"solid"}));
    let alone = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(document(&alone, ENTRY_POINT).get("simulation_setup").is_none());
    assert!(!alone.contains_key(SIMULATION_SETUP_PATH) && !project_owns_simulation_setup(&alone[ENTRY_POINT]));

    let target = s.project().unwrap().sheet_target();
    apply(&mut s, crate::simulation_setup::SET_SETUP, json!({"sheet":target.id(),"configuration":{"playback_speed":2.0}})).unwrap();
    let both = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(document(&both, ENTRY_POINT)["format"], "pcbcraft-project/75");
    assert_eq!(document(&both, ENTRY_POINT)["simulation_setup"], json!(true));
    assert!(project_owns_simulation_setup(&both[ENTRY_POINT]));
    let reopened = decode_documents(&both).unwrap();
    assert!(reopened.simulation_setup().is_some() && reopened.net_classes.has_thermal());
    assert_eq!(encode_documents(reopened).unwrap(), both);

    let refused = |documents: &crate::persistence::Documents, expected: &str| {
        let error = decode_documents(documents).unwrap_err();
        assert!(error.contains(expected), "{error}");
    };
    let mut missing = both.clone();
    missing.remove(SIMULATION_SETUP_PATH);
    refused(&missing, "require each other");
    let mut unclaimed = alone.clone();
    unclaimed.insert(SIMULATION_SETUP_PATH.into(), both[SIMULATION_SETUP_PATH].clone());
    refused(&unclaimed, "require each other");
    for (flag, expected) in [(json!(false), "simulation_setup is true or omitted"), (json!(null), "null")] {
        let mut edited = both.clone();
        let mut entry = document(&edited, ENTRY_POINT);
        entry["simulation_setup"] = flag;
        edited.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        refused(&edited, expected);
    }
}
