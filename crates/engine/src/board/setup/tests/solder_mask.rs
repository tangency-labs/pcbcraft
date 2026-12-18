//! Solder mask stackup entries through the shared setup command, inspection and the codecs.
use super::*;
use crate::board::{setup::profile::SetupProfile, silkscreen::Settings};

/// The reader's reason for refusing mask entries under an older board header.
const MASK_REFUSAL: &str = "solder mask stackup entries require board format";

/// Synthetic front and back entries; the values are test inputs, not a supplier's data.
fn masks() -> (Value, Value) {
    (
        json!({"thickness_nm":20_000,"dk_millionths":3_800_000,"df_millionths":20_000,"material":"Synthetic LPI mask",
               "source":{"document":"Synthetic test values","locator":"tests/solder_mask.rs"}}),
        json!({"thickness_nm":15_000,"dk_millionths":3_500_000}),
    )
}

/// Both sides save, reopen and inspect losslessly as one undoable edit; older headers refuse them.
#[test]
fn solder_mask_entries_round_trip_and_are_inspected() {
    let mut s = session(4);
    let original = saved_board(&s);
    let (front, back) = masks();
    let mut candidate = setup(&s);
    candidate["stackup"]["front_solder_mask"] = front.clone();
    candidate["stackup"]["back_solder_mask"] = back.clone();
    let revision = s.revision();
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    assert_eq!(s.revision(), revision + 1);
    let inspected = setup(&s);
    assert_eq!(inspected["stackup"]["front_solder_mask"], front);
    assert_eq!(inspected["stackup"]["back_solder_mask"], back);

    let documents = saved_board(&s);
    let reopened = persistence::decode_documents(&documents).unwrap();
    let stack = reopened.board_setup().unwrap();
    assert_eq!(stack, s.project().unwrap().board_setup().unwrap());
    let top = stack.solder_mask(Side::Front).unwrap();
    assert_eq!((top.thickness_nm, top.dk_millionths, top.df_millionths), (20_000, 3_800_000, Some(20_000)));
    assert_eq!(top.source.as_ref().unwrap().document, "Synthetic test values");
    let bottom = stack.solder_mask(Side::Back).unwrap();
    assert_eq!((bottom.thickness_nm, bottom.dk_millionths, bottom.df_millionths, bottom.material.as_ref()), (15_000, 3_500_000, None, None));

    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(saved_board(&s), original);
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(saved_board(&s), documents);
    for older in ["pcbcraft-board/43", "pcbcraft-board/42", "pcbcraft-board/41", "pcbcraft-board/23", "pcbcraft-board/3"] {
        refused_because(&with_header(&documents, older), MASK_REFUSAL);
    }
}

/// Copper-count changes, starting stackups and Fit keep both entries; only the strata change.
#[test]
fn solder_mask_entries_survive_layer_count_changes() {
    let mut s = session(4);
    let (front, back) = masks();
    let mut candidate = setup(&s);
    candidate["stackup"]["front_solder_mask"] = front.clone();
    candidate["stackup"]["back_solder_mask"] = back.clone();
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let masked = s.project().unwrap().board_setup().unwrap().clone();
    for count in [6, 2] {
        let resized = masked.with_copper_count(count).unwrap();
        apply(&mut s, SET_BOARD_SETUP, json!({"setup":resized}));
        let inspected = setup(&s);
        assert_eq!(inspected["stackup"]["strata"].as_array().unwrap().len() as u64, count * 2 - 1);
        assert_eq!(inspected["stackup"]["front_solder_mask"], front);
        assert_eq!(inspected["stackup"]["back_solder_mask"], back);
        let documents = saved_board(&s);
        let reopened = persistence::decode_documents(&documents).unwrap();
        assert_eq!(reopened.board_setup().unwrap().solder_mask(Side::Front), masked.solder_mask(Side::Front));
    }
    let two = s.project().unwrap().board_setup().unwrap().clone();
    let preset = two.with_starting_stackup(StackupPreset::Fr4OneOz).unwrap();
    assert_eq!(preset.stackup().front_solder_mask, masked.stackup().front_solder_mask);
    let fitted = preset.with_fitted_dielectrics(1_500_000, &BTreeSet::new()).unwrap();
    assert_eq!(fitted.stackup().back_solder_mask, masked.stackup().back_solder_mask);
}

/// A board without mask entries saves the same bytes before and after setting and clearing them.
#[test]
fn unset_solder_mask_keeps_saved_bytes() {
    let mut s = session(2);
    let original = saved_board(&s);
    let path = persistence::test_board_path(&original);
    assert!(!String::from_utf8(original[&path].clone()).unwrap().contains("solder_mask"));
    let plain = setup(&s);
    let mut candidate = plain.clone();
    candidate["stackup"]["front_solder_mask"] = masks().0;
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    assert_ne!(saved_board(&s), original);
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":plain}));
    assert_eq!(saved_board(&s), original);
}

/// Nonpositive thickness, Dk at or below 1, negative or oversized Df, nulls and unknown fields are
/// refused without changing the snapshot, revision or saved bytes; the reader refuses them too.
#[test]
fn invalid_solder_mask_values_are_refused() {
    let mut s = session(2);
    let base = setup(&s);
    let valid = masks().1;
    for (field, value, reason) in [
        ("thickness_nm", json!(0), "solder mask thickness must be"),
        ("thickness_nm", json!(-15_000), "solder mask thickness must be"),
        ("thickness_nm", json!(100_000_001), "solder mask thickness must be"),
        ("dk_millionths", json!(1_000_000), "solder mask Dk must be above 1"),
        ("dk_millionths", json!(999_999), "solder mask Dk must be above 1"),
        ("dk_millionths", json!(1_000_000_001), "solder mask Dk must be above 1"),
        ("df_millionths", json!(1_000_001), "solder mask loss tangent must be"),
        ("material", json!(" padded"), "solder mask material"),
        ("source", json!({"document":""}), "source document"),
    ] {
        for side in ["front_solder_mask", "back_solder_mask"] {
            let mut candidate = base.clone();
            candidate["stackup"][side] = valid.clone();
            candidate["stackup"][side][field] = value.clone();
            let params = json!({"setup":candidate,"expected_revision":s.revision()});
            reject_because(&mut s, SET_BOARD_SETUP, params, reason);
        }
    }
    for mask in [
        json!(null),
        json!({}),
        json!({"thickness_nm":15_000}),
        json!({"thickness_nm":15_000,"dk_millionths":3_500_000,"df_millionths":-1}),
        json!({"thickness_nm":15_000,"dk_millionths":3_500_000,"df_millionths":null}),
        json!({"thickness_nm":15_000,"dk_millionths":3_500_000,"frequency_hz":1_000_000_000}),
        json!({"thickness_nm":15.5,"dk_millionths":3_500_000}),
    ] {
        let mut candidate = base.clone();
        candidate["stackup"]["front_solder_mask"] = mask;
        let params = json!({"setup":candidate,"expected_revision":s.revision()});
        reject(&mut s, SET_BOARD_SETUP, params);
    }
    let mut candidate = base.clone();
    candidate["stackup"]["front_solder_mask"] = valid.clone();
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let documents = saved_board(&s);
    let path = persistence::test_board_path(&documents);
    let text = String::from_utf8(documents[&path].clone()).unwrap();
    assert!(text.contains("\"dk_millionths\":3500000"));
    let mut changed = documents.clone();
    changed.insert(path, text.replace("\"dk_millionths\":3500000", "\"dk_millionths\":1000000").into_bytes());
    refused_because(&changed, "solder mask Dk must be above 1");
}

/// Current setup profiles carry the entries and import replaces the board's; historical headers refuse them.
#[test]
fn setup_profiles_carry_solder_mask_entries_in_the_current_format() {
    let mut s = session(2);
    let mut candidate = setup(&s);
    candidate["stackup"]["front_solder_mask"] = masks().0;
    apply(&mut s, SET_BOARD_SETUP, json!({"setup":candidate}));
    let masked = s.project().unwrap().board_setup().unwrap().clone();
    let profile = SetupProfile::new("Masked".into(), masked.clone(), Settings::default()).unwrap();
    let bytes = profile.encode().unwrap();
    assert_eq!(SetupProfile::decode(&bytes).unwrap(), profile);
    let plain = BoardSetup::preset(2).unwrap();
    assert_eq!(plain.with_profile(&profile).unwrap().solder_mask(Side::Front), masked.solder_mask(Side::Front));
    let cleared = SetupProfile::new("Plain".into(), plain.clone(), Settings::default()).unwrap();
    assert_eq!(masked.with_profile(&cleared).unwrap().solder_mask(Side::Front), None);
    for historical in ["pcbcraft-setup-profile/1", "pcbcraft-setup-profile/2", "pcbcraft-setup-profile/5"] {
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value["format"] = json!(historical);
        let error = SetupProfile::decode(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert!(error.contains("Solder mask stackup entries require setup profile format"), "{historical}: {error}");
    }
}
