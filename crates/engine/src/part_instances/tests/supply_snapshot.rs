use super::*;
use crate::supply_fixtures::Snapshot;
use std::collections::BTreeMap;

/// Only the exact orderable revision gets an observation, separate from encoded bytes and history.
#[test]
fn fixture_observations_do_not_change_authored_bytes_or_history() {
    let mut session = fixture(false);
    let params = placement(&session, true);
    let exact: Reference = serde_json::from_value(params["manufacturer"].clone()).unwrap();
    apply(&mut session, PLACE_PART, params);
    let mut generic = placement(&session, false);
    generic["x_nm"] = json!(10_000_000);
    apply(&mut session, PLACE_PART, generic);
    let initial = session.snapshot().unwrap();
    let docs = encode_documents(initial.clone()).unwrap();
    let rev = session.revision();
    let components = |session: &Session| session.inspect()["project"]["components"].clone();
    assert!(components(&session)[0].get("supply_snapshot").is_none());
    let newer = Reference { revision: exact.revision + 1, ..exact.clone() };
    let partial = Snapshot::new("2026-11-12", "Test supplier", None, Some(0), None).unwrap();
    session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), partial)]))).unwrap();
    assert_eq!(
        components(&session)[0]["supply_snapshot"],
        json!({"date":"2026-11-12","source":"Test supplier","price":null,"stock":0,"lifecycle":null})
    );
    let data = Snapshot::new("2026-11-12", "Test supplier", Some("USD 0.25"), Some(0), Some("Active")).unwrap();
    session.set_supply_fixtures(Some(BTreeMap::from([(newer, data.clone())]))).unwrap();
    assert!(components(&session)[0].get("supply_snapshot").unwrap().is_null());
    session.set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), data)]))).unwrap();
    let invalid = Reference { revision: 0, ..exact.clone() };
    let other = Snapshot::new("2026-11-13", "Other synthetic source", None, Some(5), None).unwrap();
    assert_eq!(
        session.set_supply_fixtures(Some(BTreeMap::from([(invalid, other)]))).unwrap_err(),
        "Definition references require a positive revision."
    );
    let result = components(&session);
    assert_eq!(result[0]["supply_snapshot"], json!({"date":"2026-11-12","source":"Test supplier","price":"USD 0.25","stock":0,"lifecycle":"Active"}));
    assert!(result[1].get("supply_snapshot").unwrap().is_null());
    assert_eq!(session.revision(), rev);
    assert!(Arc::ptr_eq(&initial, &session.snapshot().unwrap()));
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), docs);
    session.apply("edit.undo", &Json::Null).unwrap();
    assert_eq!(components(&session).as_array().unwrap().len(), 1);
    assert_eq!(components(&session)[0]["supply_snapshot"], result[0]["supply_snapshot"]);
    session.apply("edit.redo", &Json::Null).unwrap();
    assert_eq!(components(&session), result);
    session.set_supply_fixtures(None).unwrap();
    assert!(components(&session)[0].get("supply_snapshot").is_none());
}

/// Missing provenance and impossible dates cannot reach either inspection or properties.
#[test]
fn undated_and_unattributed_observations_are_refused() {
    for date in ["", "2026-2-03", "2026-02-29", "1900-02-29", "2028-04-31", "0000-03-01", "2026-00-10", "2026-13-01", "2026-01-00", "２０-12-01"] {
        assert_eq!(Snapshot::new(date, "Fixture", None, Some(0), None).unwrap_err(), "Supply fixtures require a date in YYYY-MM-DD form.");
    }
    assert!(Snapshot::new("2028-02-29", "Fixture", None, Some(0), None).is_ok());
    assert!(Snapshot::new("2000-02-29", "Fixture", None, Some(0), None).is_ok());
    let limit = "x".repeat(120);
    let over = "x".repeat(121);
    assert!(Snapshot::new("2028-02-29", &limit, Some(&limit), Some(0), Some(&limit)).is_ok());
    for bad in [
        Snapshot::new("2028-02-29", "  ", None, Some(0), None),
        Snapshot::new("2028-02-29", &over, None, Some(0), None),
        Snapshot::new("2028-02-29", "Fixture\nline", None, Some(0), None),
        Snapshot::new("2028-02-29", "Fixture", Some("  "), Some(0), None),
        Snapshot::new("2028-02-29", "Fixture", Some(&over), Some(0), None),
        Snapshot::new("2028-02-29", "Fixture", Some("USD\0 0.25"), Some(0), None),
        Snapshot::new("2028-02-29", "Fixture", None, Some(0), Some("\t")),
        Snapshot::new("2028-02-29", "Fixture", None, Some(0), Some(&over)),
    ] {
        assert_eq!(bad.unwrap_err(), "Supply fixture text must contain 1–120 printable characters.");
    }
    let trimmed = Snapshot::new("2028-02-29", "  Fixture  ", Some(" USD 1.00 "), Some(0), Some(" Active ")).unwrap();
    assert_eq!(trimmed.source(), "Fixture");
    assert_eq!(trimmed.price(), Some("USD 1.00"));
    assert_eq!(trimmed.lifecycle(), Some("Active"));
    assert_eq!(Snapshot::new("2028-02-29", "Fixture", None, None, None).unwrap_err(), "A supply fixture needs at least one observation.");
}
