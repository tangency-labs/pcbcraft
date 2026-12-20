use super::*;
use crate::supply_fixtures::Snapshot;
use std::collections::BTreeMap;

/// Warm the summary cache on each read and check it against the uncached inspection.
fn components(session: &Session) -> Json {
    let page = session.inspect_page(&json!({"kind": "summary"})).unwrap();
    assert!(page["next_cursor"].is_null());
    let (pairs, remainder) = page["chunk_hex"].as_str().unwrap().as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    let bytes: Vec<_> = pairs.iter().map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect();
    let inspection = session.inspect();
    assert_eq!(serde_json::from_slice::<Json>(&bytes).unwrap(), inspection);
    inspection["project"]["components"].clone()
}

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

#[test]
fn independent_offers_refresh_and_expire_without_touching_history() {
    use crate::supply_fixtures::{Offer, PriceBreak};
    let mut session = fixture(false);
    let params = placement(&session, true);
    let exact: Reference = serde_json::from_value(params["manufacturer"].clone()).unwrap();
    apply(&mut session, PLACE_PART, params);
    let project = session.snapshot().unwrap();
    let bytes = encode_documents(project.clone()).unwrap();
    let before = (session.revision(), session.undo.len(), session.redo.len());
    let unchanged = |session: &Session| {
        assert_eq!((session.revision(), session.undo.len(), session.redo.len()), before);
        assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
    };
    let other = Reference { revision: exact.revision + 1, ..exact.clone() };
    let offer = Offer {
        supplier: "East".into(),
        source: "Warehouse E".into(),
        sku: Some("E1".into()),
        packaging: Some("Tube".into()),
        minimum_order: Some(5),
        availability: Some("In stock".into()),
        stock: Some(90),
        currency: Some("EUR".into()),
        breaks: vec![PriceBreak { quantity: 5, unit_price: "0.00".into() }],
    };
    let second = Offer {
        supplier: "West".into(),
        source: "Warehouse W".into(),
        sku: None,
        packaging: None,
        minimum_order: None,
        availability: None,
        stock: None,
        currency: None,
        breaks: vec![],
    };
    let capture = |hour, retain| {
        Snapshot::from_offers(&format!("2026-11-12T{hour}:00:00Z"), "Maker", Some("Discontinued"), vec![offer.clone(), second.clone()], retain)
    };
    assert!(capture("24", None).is_err());
    let mut invalid = offer.clone();
    invalid.breaks.push(invalid.breaks[0].clone());
    assert!(Snapshot::from_offers("2026-11-12T10:00:00Z", "Maker", None, vec![invalid], None).is_err());
    session
        .set_supply_fixtures(Some(BTreeMap::from([(exact.clone(), capture("10", None).unwrap()), (other.clone(), capture("11", None).unwrap())])))
        .unwrap();
    unchanged(&session);
    let inspect = |s: &Session| components(s)[0]["supply_snapshot"].clone();
    let initial = inspect(&session);
    assert_eq!(initial["lifecycle"], "Discontinued");
    assert_eq!(initial["offers"][0]["stock"], 90);
    assert_eq!(initial["offers"][0]["breaks"][0]["unit_price"], "0.00");
    assert!(initial["offers"][1]["stock"].is_null());
    assert_eq!(inspect(&session), initial);
    unchanged(&session);
    session.refresh_supply_fixture(&exact, None, 0).unwrap();
    assert!(inspect(&session).is_null());
    assert!(session.supply_refresh_expired(&exact));
    unchanged(&session);
    session.refresh_supply_fixture(&exact, Some(capture("12", Some(8)).unwrap()), 2).unwrap();
    let fresh = inspect(&session);
    assert_eq!(fresh["observed_at"], "2026-11-12T12:00:00Z");
    assert_eq!(fresh["age_hours"], 0);
    assert_eq!(fresh["refresh_failed"], false);
    unchanged(&session);
    session.refresh_supply_fixture(&exact, None, 7).unwrap();
    let stale = inspect(&session);
    assert_eq!(stale["age_hours"], 7);
    assert_eq!(stale["refresh_failed"], true);
    assert_eq!(stale["offers"], fresh["offers"]);
    assert_eq!(inspect(&session), stale);
    unchanged(&session);
    session.refresh_supply_fixture(&exact, None, 1).unwrap();
    assert!(inspect(&session).is_null());
    assert_eq!(session.inspect()["project"]["components"][0]["supply_refresh_failed"], true);
    assert_eq!(session.supply_fixture(&other).unwrap().observed_at(), "2026-11-12T11:00:00Z");
    let mut independent = Session::default();
    independent.open_snapshot(project.clone());
    assert!(independent.inspect()["project"]["components"][0].get("supply_snapshot").is_none());
    unchanged(&session);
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
