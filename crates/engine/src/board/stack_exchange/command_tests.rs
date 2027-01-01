//! Exchange queries use the same board, revision, preview authority and undo path as setup edits.
use super::{EXPORT_STACKUP_IPC2581, PREVIEW_STACKUP_IPC2581, tests::fixture};
use crate::{CANCEL_BOARD_SETUP_PREVIEW, CommandError, SET_BOARD_SETUP, Session, SessionScope, error_codes::ErrorCode, persistence};
use serde_json::{Value, json};
use std::sync::Arc;

/// Export a command-generated board through the catalog, with an explicit physical owner.
fn exported(session: &mut Session) -> String {
    let board = session.project().unwrap().board_target().unwrap().board;
    session
        .execute(EXPORT_STACKUP_IPC2581, &json!({"board":board,"timestamp":"2026-01-01T00:00:00Z","expected_revision":session.revision()}))
        .unwrap()["ipc2581"]["xml"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Request a new review at the current revision without adopting the normalized setup.
fn preview(session: &mut Session, xml: &str) -> Value {
    session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":xml,"expected_revision":session.revision()})).unwrap()
}

/// Change one finished copper thickness and the corresponding declared overall dimension.
fn thicker(xml: &str) -> String {
    xml.replacen("thickness=\"0.035001\"", "thickness=\"0.036001\"", 1).replacen("overallThickness=\"1.210021\"", "overallThickness=\"1.211021\"", 1)
}

/// Consume precisely the reviewed candidate through the sole authored setup mutation.
fn adopt(session: &mut Session, reviewed: &Value) -> Result<u64, CommandError> {
    session.apply(
        SET_BOARD_SETUP,
        &json!({"setup":reviewed["setup"],"plan_token":reviewed["board_setup_preview"]["plan_token"],"expected_revision":session.revision()}),
    )
}

/// Own six-layer export/re-import preserves every typed setup field, including sourced reports;
/// a changed candidate is read-only until Apply and one Undo restores the original saved bytes.
#[test]
fn six_layer_shared_exchange_preview_apply_and_undo() {
    let mut session = fixture();
    let snapshot = session.snapshot().unwrap();
    let before = session.inspect();
    let saved = persistence::encode_documents(snapshot.clone()).unwrap();
    let xml = exported(&mut session);
    let own = preview(&mut session, &xml);
    assert_eq!(own["setup"], json!(snapshot.board_setup().unwrap()));
    assert_eq!(own["reported_properties"], json!([]));
    assert_eq!(own["board_setup_preview"]["can_apply"], true);
    let changed = preview(&mut session, &thicker(&xml));
    assert_eq!(changed["setup"]["stackup"]["strata"][0]["thickness_nm"], 36_001);
    assert_eq!(changed["setup"]["stackup"]["finished_thickness_nm"], 1_211_021);
    assert_eq!(changed["revision"], session.revision());
    assert_eq!(session.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(persistence::encode_documents(session.snapshot().unwrap()).unwrap(), saved);
    let revision = session.revision();
    assert_eq!(adopt(&mut session, &changed).unwrap(), revision + 1);
    assert_eq!(json!(session.project().unwrap().board_setup().unwrap()), changed["setup"]);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(persistence::encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// A retired copper member is reported by exact group/layer IDs while the token binds the pruned setup.
#[test]
fn exchange_review_reports_retired_group_members_and_applies_normalized_setup() {
    let mut session = fixture();
    let mut setup = json!(session.project().unwrap().board_setup().unwrap());
    let group = crate::fresh_id().unwrap();
    let kept = setup["stackup"]["strata"][0]["layer"].clone();
    let retired = setup["stackup"]["strata"][2]["layer"].clone();
    setup["stackup"]["layer_groups"] = json!([{"id":group,"name":"Synthetic signal group","layers":[kept, retired]}]);
    session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    let revision = session.revision();
    let mut xml = exported(&mut session);
    let ranges: Vec<_> = xml
        .match_indices("<StackupLayer ")
        .skip(1)
        .take(4)
        .map(|(start, _)| {
            let close = "</StackupLayer>";
            start..(start + xml[start..].find(close).unwrap() + close.len())
        })
        .collect();
    assert_eq!(ranges.len(), 4);
    for range in ranges.into_iter().rev() {
        xml.replace_range(range, "");
    }
    let reviewed = preview(&mut session, &xml);
    assert_eq!(reviewed["setup"]["stackup"]["layer_groups"][0]["layers"], json!([kept]));
    assert_eq!(reviewed["board_setup_preview"]["changes"]["pruned_group_memberships"], json!([{"group":group,"layers":[retired]}]));
    assert_eq!(reviewed["board_setup_preview"]["can_apply"], true, "{reviewed}");
    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
    assert_eq!(json!(session.project().unwrap().board_setup().unwrap()), reviewed["setup"]);
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(json!(session.project().unwrap().board_setup().unwrap().stackup().layer_groups[0].layers), json!([kept, retired]));
}

/// A foreign material identity keeps unqualified numeric data in the transient command result,
/// not in newly authored reports, while the existing sourced catalog record is not rewritten.
#[test]
fn unqualified_exchange_properties_survive_review_but_not_native_adoption() {
    let mut session = fixture();
    let snapshot = session.snapshot().unwrap();
    let saved = persistence::encode_documents(snapshot.clone()).unwrap();
    let identity = super::material_spec_id(snapshot.board_setup().unwrap().materials()[0].reference());
    let xml = exported(&mut session).replace(&identity, "external-material");
    let reviewed = preview(&mut session, &xml);
    let properties = reviewed["reported_properties"].as_array().unwrap();
    assert_eq!(properties.len(), 3);
    assert!(properties.iter().any(|p| p["quantity"] == "dk" && p["value"] == 4_200_001 && p["frequency_hz"] == 1_000_000_000_u64));
    assert!(properties.iter().any(|p| p["quantity"] == "df" && p["value"] == 15_001));
    assert!(properties.iter().any(|p| p["quantity"] == "tg" && p["value"] == 170_001 && p["method"] == "dsc"));
    assert!(reviewed["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("reported, not stored")));
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    let revision = session.revision();
    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
    let setup = session.project().unwrap().board_setup().unwrap();
    let original = &snapshot.board_setup().unwrap().materials()[0];
    assert_eq!(setup.materials().iter().find(|m| m.id == original.id), Some(original));
    let added = setup.materials().iter().find(|m| m.id != original.id).unwrap();
    assert!(added.dielectric.is_empty());
    assert!(added.tg.is_empty());
    for stratum in &setup.stackup().strata {
        if let crate::board::setup::Stratum::Dielectric {
            construction: Some(crate::board::materials::Construction::Core { material: Some(reference), .. }),
            ..
        } = stratum
        {
            assert_eq!(*reference, added.reference());
        }
    }
    session.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(persistence::encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// Applying a foreign import once must not allocate another identity or store its transient values on re-import.
#[test]
fn foreign_material_reimport_after_apply_keeps_catalog_and_references_stable() {
    let mut session = fixture();
    let original = session.project().unwrap().board_setup().unwrap().materials()[0].clone();
    let xml = exported(&mut session).replace(&super::material_spec_id(original.reference()), "external-material");
    let first = preview(&mut session, &xml);
    assert_eq!(first["setup"]["materials"].as_array().unwrap().len(), 2);
    assert_eq!(first["reported_properties"].as_array().unwrap().len(), 3);
    adopt(&mut session, &first).unwrap();
    let applied = session.snapshot().unwrap();
    assert!(applied.board_setup().unwrap().materials().contains(&original));
    assert_eq!(first["setup"], json!(applied.board_setup().unwrap()));
    let second = preview(&mut session, &xml);
    assert_eq!(second["setup"], first["setup"]);
    assert_eq!(second["reported_properties"], first["reported_properties"]);
    assert!(Arc::ptr_eq(&applied, &session.snapshot().unwrap()));
}

/// A full catalog still accepts a reused placeholder, but refuses a new material without replacing the preview.
#[test]
fn foreign_material_catalog_limit_charges_only_new_placeholders() {
    use crate::board::materials::{MAX_MATERIALS, Material};

    let mut session = fixture();
    let original = session.project().unwrap().board_setup().unwrap().materials()[0].clone();
    let xml = exported(&mut session).replace(&super::material_spec_id(original.reference()), "external-material");
    let mut setup = json!(session.project().unwrap().board_setup().unwrap());
    let catalog = setup["materials"].as_array_mut().unwrap();
    for index in 1..MAX_MATERIALS - 1 {
        catalog.push(json!(Material::new(format!("Catalog-only material {index}")).unwrap()));
    }
    session.apply(SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":session.revision()})).unwrap();
    let last_good = preview(&mut session, &xml);
    assert_eq!(last_good["setup"]["materials"].as_array().unwrap().len(), MAX_MATERIALS);
    adopt(&mut session, &last_good).unwrap();
    let reused = preview(&mut session, &xml);
    assert_eq!(reused["setup"], last_good["setup"]);
    let revision = session.revision();
    let applied = session.snapshot().unwrap();
    let other = xml.replace("Synthetic laminate", "Different foreign laminate");
    let error = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":other,"expected_revision":revision})).unwrap_err();
    assert!(matches!(error, CommandError::InvalidParams(message) if message == "IPC-2581 candidate exceeds native material catalog limits"));
    assert!(Arc::ptr_eq(&applied, &session.snapshot().unwrap()));
    assert_eq!(json!(session.board_setup_preview().unwrap()), reused["board_setup_preview"]);
}

/// Malformed, ambiguous, stale and foreign requests cannot revoke an earlier valid review;
/// successful cancellation does revoke it, without an authored step or a different refusal path.
#[test]
fn invalid_exchange_requests_preserve_authority_and_cancel_revokes_it() {
    let mut session = fixture();
    let xml = exported(&mut session);
    let reviewed = preview(&mut session, &thicker(&xml));
    let token = reviewed["board_setup_preview"]["plan_token"].clone();
    let revision = session.revision();
    let before = session.inspect();
    let snapshot = session.snapshot().unwrap();
    let start = xml.find("<Stackup ").unwrap();
    let end = xml.find("</Stackup>").unwrap() + "</Stackup>".len();
    let multiple = xml.replace("</CadData>", &format!("{}</CadData>", &xml[start..end]));
    for (params, reason, code) in [
        (json!({"xml":"<IPC-2581","expected_revision":revision}), "well-formed XML without a DTD", "invalid_params"),
        (
            json!({"xml":"<!DOCTYPE IPC-2581 [<!ENTITY x SYSTEM 'file:///not-read'>]><IPC-2581 revision='C'/>","expected_revision":revision}),
            "well-formed XML without a DTD",
            "invalid_params",
        ),
        (json!({"xml":multiple,"expected_revision":revision}), "select exactly one", "invalid_params"),
        (json!({"xml":xml,"stackup":"absent-stack","expected_revision":revision}), "select exactly one", "invalid_params"),
        (json!({"xml":xml,"stackup":7,"expected_revision":revision}), "stackup", "invalid_params"),
        (json!({"xml":xml,"board":crate::fresh_id().unwrap(),"expected_revision":revision}), "unknown board ID", "not_found"),
        (json!({"xml":xml,"expected_revision":revision-1}), "project changed", "stale_revision"),
        (json!({"xml":xml,"extra":true,"expected_revision":revision}), "extra", "invalid_params"),
    ] {
        let error = session.execute(PREVIEW_STACKUP_IPC2581, &params).unwrap_err();
        assert_eq!(error.code().as_str(), code, "{error:?}");
        if code == "stale_revision" {
            assert!(matches!(error, CommandError::StaleRevision { current } if current == revision), "{error:?}");
        }
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(json!(session.board_setup_preview().unwrap())["plan_token"], token);
        assert_eq!(session.inspect(), before);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }
    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
    session.apply("edit.undo", &json!({})).unwrap();
    let reviewed = preview(&mut session, &thicker(&xml));
    let before = session.inspect();
    session.execute(CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token":reviewed["board_setup_preview"]["plan_token"]})).unwrap();
    assert_eq!(session.inspect(), before);
    let error = adopt(&mut session, &reviewed).unwrap_err();
    assert!(matches!(error, CommandError::Unavailable(_)), "{error:?}");
    assert!(error.to_string().contains("unknown, stale or replaced board setup preview"), "{error}");
    assert_eq!(session.inspect(), before);
}

/// Neither matching a pinned revision nor creating a placeholder can choose between two product names.
#[test]
fn conflicting_dielectric_products_preserve_prior_preview_authority() {
    let mut session = fixture();
    let xml = exported(&mut session);
    let reviewed = preview(&mut session, &thicker(&xml));
    let revision = session.revision();
    let snapshot = session.snapshot().unwrap();
    let before = session.inspect();
    let key = super::material_spec_id(snapshot.board_setup().unwrap().materials()[0].reference());
    let original = r#"<Property text="Synthetic laminate"/>"#;
    let other = r#"<Property text="Different stock"/>"#;
    let separate = r#"</Dielectric><Dielectric type="PRODUCT_NAME">"#;
    for source in [xml.replace(&key, "external-stock"), xml] {
        for separator in ["", separate] {
            for (first, second) in [(original, other), (other, original)] {
                let changed = source.replace(original, &format!("{first}{separator}{second}"));
                let error = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":changed,"expected_revision":revision})).unwrap_err();
                assert_eq!(error, CommandError::InvalidParams("conflicting IPC-2581 dielectric product names".into()));
                assert_eq!(json!(session.board_setup_preview().unwrap()), reviewed["board_setup_preview"]);
                assert_eq!(session.inspect(), before);
                assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
            }
        }
    }
    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
}

/// Open the same exportable six-layer snapshot in a read-only reader and an unrestricted control.
fn reader_and_control() -> (Session, Session, Arc<crate::Project>) {
    let snapshot = fixture().snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(snapshot.clone());
    let mut control = Session::default();
    control.open_snapshot(snapshot.clone());
    (reader, control, snapshot)
}

/// Stack export is a reviewed read: a read-only session returns the same XML as an edit
/// session through both dispatch paths, and keeps the revision, snapshot, saved bytes and
/// setup preview unchanged.
#[test]
fn read_only_sessions_export_stacks_like_edit_sessions() {
    let (mut reader, mut control, snapshot) = reader_and_control();
    let saved = persistence::encode_documents(snapshot.clone()).unwrap();
    let before = reader.inspect();
    let revision = reader.revision();
    let params = json!({"timestamp":"2026-01-01T00:00:00Z","expected_revision":revision});
    let expected = control.execute(EXPORT_STACKUP_IPC2581, &params).unwrap();
    let actual = reader.execute(EXPORT_STACKUP_IPC2581, &params).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(actual, expected);
    assert!(actual["ipc2581"]["xml"].as_str().is_some_and(|xml| xml.contains("Stackup")));
    assert_eq!(reader.apply(EXPORT_STACKUP_IPC2581, &params).unwrap(), revision);
    assert!(reader.board_setup_preview().is_none());
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert_eq!(persistence::encode_documents(reader.snapshot().unwrap()).unwrap(), saved);
}

/// Stack review is a reviewed read on the catalog, apply and direct host paths: a read-only
/// session gets the edit session's report and a setup preview token, but adopting it is
/// still refused and cancelling leaves the project, revision and saved bytes unchanged.
#[test]
fn read_only_sessions_review_stacks_on_every_path_but_cannot_adopt() {
    let (mut reader, mut control, snapshot) = reader_and_control();
    let saved = persistence::encode_documents(snapshot.clone()).unwrap();
    let xml = thicker(&exported(&mut control));
    let before = reader.inspect();
    let revision = reader.revision();
    let params = json!({"xml":xml,"expected_revision":revision});
    let without_token = |mut report: Value| {
        let token = report["board_setup_preview"].as_object_mut().unwrap().remove("plan_token").unwrap();
        assert!(token.is_string());
        report
    };
    let expected = without_token(control.execute(PREVIEW_STACKUP_IPC2581, &params).unwrap());
    let mut checked = false;
    let direct = reader
        .preview_stackup_ipc2581_with_reply_check(&params, |_| {
            checked = true;
            Ok::<(), CommandError>(())
        })
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(checked, "the direct path checks its reply");
    assert_eq!(without_token(direct), expected);
    assert_eq!(reader.apply(PREVIEW_STACKUP_IPC2581, &params).unwrap(), revision);
    let reviewed = reader.execute(PREVIEW_STACKUP_IPC2581, &params).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(without_token(reviewed.clone()), expected);
    let token = reviewed["board_setup_preview"]["plan_token"].clone();
    assert_eq!(json!(reader.board_setup_preview().unwrap())["plan_token"], token);
    assert_eq!(reader.revision(), revision);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));

    let error = adopt(&mut reader, &reviewed).unwrap_err();
    assert_eq!(error.code(), ErrorCode::OutOfScope, "{error}");
    assert_eq!(error.details(), json!({"command":SET_BOARD_SETUP,"scope":"read_only"}));
    assert_eq!(json!(reader.board_setup_preview().unwrap())["plan_token"], token);
    reader.execute(CANCEL_BOARD_SETUP_PREVIEW, &json!({"plan_token":token})).unwrap();
    assert!(reader.board_setup_preview().is_none());
    assert_eq!(reader.revision(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &reader.snapshot().unwrap()));
    assert_eq!(persistence::encode_documents(reader.snapshot().unwrap()).unwrap(), saved);
}

/// Published command schemas carry the same byte, length and pattern bounds as runtime validation.
#[test]
fn exchange_command_schemas_publish_and_enforce_bounds() {
    let export_schema = crate::command(EXPORT_STACKUP_IPC2581).unwrap().to_json();
    let preview_schema = crate::command(PREVIEW_STACKUP_IPC2581).unwrap().to_json();
    assert_eq!(export_schema["params"]["properties"]["timestamp"]["pattern"], json!("^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}Z$"));
    assert_eq!(preview_schema["params"]["properties"]["xml"]["maxLength"], json!(super::MAX_XML_BYTES));
    assert_eq!(preview_schema["params"]["properties"]["stackup"]["minLength"], json!(1));
    assert_eq!(preview_schema["params"]["properties"]["stackup"]["maxLength"], json!(super::MAX_STACKUP_NAME_CHARS));

    let mut session = fixture();
    let xml = exported(&mut session);
    let revision = session.revision();
    let bad_timestamp =
        session.execute(EXPORT_STACKUP_IPC2581, &json!({"timestamp":"2026-01-01 00:00:00Z","expected_revision":revision})).unwrap_err();
    assert!(matches!(bad_timestamp, CommandError::InvalidParams(_)), "{bad_timestamp:?}");
    let empty_stackup = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":xml,"stackup":"","expected_revision":revision})).unwrap_err();
    assert!(matches!(empty_stackup, CommandError::InvalidParams(_)), "{empty_stackup:?}");
    let long_stackup = "s".repeat(super::MAX_STACKUP_NAME_CHARS + 1);
    let overlong_stackup =
        session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":xml,"stackup":long_stackup,"expected_revision":revision})).unwrap_err();
    assert!(matches!(overlong_stackup, CommandError::InvalidParams(_)), "{overlong_stackup:?}");
    let oversized_xml = "x".repeat(super::MAX_XML_BYTES + 1);
    let over_xml = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml":oversized_xml,"expected_revision":revision})).unwrap_err();
    assert!(matches!(over_xml, CommandError::InvalidParams(_)), "{over_xml:?}");
}

/// A host commit gate refusal preserves empty or prior preview authority, and invalid/stale
/// requests fail before reaching the gate.
#[test]
fn ipc2581_preview_commit_gate_only_publishes_authorized_previews() {
    #[derive(Debug, PartialEq)]
    enum HostError {
        Command(CommandError),
        Refused,
    }
    impl From<CommandError> for HostError {
        fn from(error: CommandError) -> Self {
            Self::Command(error)
        }
    }

    let mut session = fixture();
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let inspection = session.inspect();
    let xml = thicker(&exported(&mut session));
    let params = json!({"xml":xml,"expected_revision":revision});

    assert_eq!(session.preview_stackup_ipc2581_with_reply_check(&params, |_| Err(HostError::Refused)), Err(HostError::Refused));
    assert!(session.board_setup_preview().is_none());

    let prior = preview(&mut session, &xml);
    assert_eq!(session.preview_stackup_ipc2581_with_reply_check(&params, |_| Err(HostError::Refused)), Err(HostError::Refused));
    assert_eq!(json!(session.board_setup_preview().unwrap()), prior["board_setup_preview"]);

    let stale = json!({"xml":xml,"expected_revision":revision - 1});
    let no_gate = |_: &Value| -> Result<(), HostError> { panic!("unexpected host authorization") };
    assert_eq!(
        session.preview_stackup_ipc2581_with_reply_check(&stale, no_gate),
        Err(HostError::Command(CommandError::StaleRevision { current: revision }))
    );
    assert_eq!(json!(session.board_setup_preview().unwrap()), prior["board_setup_preview"]);

    let reply = session.preview_stackup_ipc2581_with_reply_check(&params, |_| Ok::<(), HostError>(())).unwrap();
    assert_ne!(reply["board_setup_preview"]["plan_token"], prior["board_setup_preview"]["plan_token"]);
    assert_eq!(json!(session.board_setup_preview().unwrap()), reply["board_setup_preview"]);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.inspect(), inspection);
}

/// Read-only IPC-2581 stackup export succeeds on boards with active teardrops, while previewing a
/// stackup replacement remains gated by the copper-geometry teardrop guard.
#[test]
fn export_stackup_runs_on_teardrop_board_while_preview_stays_gated() {
    use crate::{
        ADD_TRACKS, ADD_VIA,
        board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED, ViaTeardrop},
        schematic::Point,
    };

    let mut session = fixture();
    let target = session.project().unwrap().board_target().unwrap();
    let front = session
        .project()
        .unwrap()
        .board_setup()
        .unwrap()
        .layers()
        .iter()
        .find(|l| l.purpose == crate::board::setup::LayerPurpose::Copper)
        .unwrap()
        .id;
    crate::board::drc::tests::outline_square(&mut session, -5, -5, 50);
    let via_at = Point { x_nm: 0, y_nm: 20_000_000 };
    let track_end = Point { x_nm: 600_000, y_nm: 20_000_000 };
    session
        .apply(
            ADD_VIA,
            &json!({"board": target.board, "at": via_at, "via_diameter_nm": 500_000, "via_drill_nm": 300_000, "expected_revision": session.revision()}),
        )
        .unwrap();
    session
        .apply(
            ADD_TRACKS,
            &json!({"board": target.board, "layer": front, "width_nm": 100_000, "points": [via_at, track_end], "expected_revision": session.revision()}),
        )
        .unwrap();
    let (via, track) = {
        let view = session.project().unwrap().board_view(target).unwrap();
        (view.vias()[0].id, view.tracks()[0].id)
    };
    let intent = ViaTeardrop {
        id: uuid::Uuid::from_u128(0x7ea1),
        board: target,
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
    };
    session
        .execute(
            EDIT_TEARDROPS,
            &json!({"board": target.board, "expected_revision": session.revision(), "edits": {"add": [Record::from(intent)], "remove": []}}),
        )
        .unwrap();
    assert_eq!(session.project().unwrap().board_view(target).unwrap().teardrops().len(), 1);

    let xml = exported(&mut session);
    assert!(xml.contains("<IPC-2581"));
    let preview_err =
        session.execute(PREVIEW_STACKUP_IPC2581, &json!({"board": target.board, "xml": xml, "expected_revision": session.revision()})).unwrap_err();
    assert_eq!(preview_err, CommandError::Unavailable(UNSUPPORTED.into()));
}

/// Renaming the selected StackupGroup to a referenced layer or referencing a group directly fails
/// preview without revoking an earlier valid preview token.
#[test]
fn ambiguous_stackup_group_reference_is_refused_without_revoking_preview() {
    let mut session = fixture();
    let xml = exported(&mut session);
    let reviewed = preview(&mut session, &thicker(&xml));
    let token = reviewed["board_setup_preview"]["plan_token"].clone();
    let revision = session.revision();
    let before = session.inspect();
    let snapshot = session.snapshot().unwrap();

    let doc = roxmltree::Document::parse(&xml).unwrap();
    let first_layer = doc.descendants().find(|n| n.tag_name().name() == "StackupLayer").unwrap().attribute("layerOrGroupRef").unwrap();
    let colliding = xml.replacen("name=\"laminate\"", &format!("name=\"{first_layer}\""), 1);
    let group_target = xml.replacen(&format!("layerOrGroupRef=\"{first_layer}\""), "layerOrGroupRef=\"laminate\"", 1);

    for (candidate_xml, reason) in
        [(colliding, "ambiguous between layer and stackup group"), (group_target, "stackup group references are not supported")]
    {
        let error = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml": candidate_xml, "expected_revision": revision})).unwrap_err();
        assert!(matches!(error, CommandError::InvalidParams(ref message) if message.contains(reason)), "{error:?}");
        assert_eq!(json!(session.board_setup_preview().unwrap())["plan_token"], token);
        assert_eq!(session.inspect(), before);
        assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    }

    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
}

/// A copper Layer/@side contradiction is refused before publication, preserving any prior preview.
#[test]
fn copper_side_conflict_preserves_prior_preview_authority() {
    let mut session = fixture();
    let xml = exported(&mut session);
    let reviewed = preview(&mut session, &thicker(&xml));
    let token = reviewed["board_setup_preview"]["plan_token"].clone();
    let revision = session.revision();
    let before = session.inspect();
    let snapshot = session.snapshot().unwrap();

    let swapped_outer = xml.replacen("sequence=\"1\"", "sequence=\"__TMP__\"", 1).replacen("sequence=\"11\"", "sequence=\"1\"", 1).replacen(
        "sequence=\"__TMP__\"",
        "sequence=\"11\"",
        1,
    );
    let error = session.execute(PREVIEW_STACKUP_IPC2581, &json!({"xml": swapped_outer, "expected_revision": revision})).unwrap_err();
    assert_eq!(error, CommandError::InvalidParams("IPC-2581 copper layer side contradicts stack order".into()));
    assert_eq!(json!(session.board_setup_preview().unwrap())["plan_token"], token);
    assert_eq!(session.inspect(), before);
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(adopt(&mut session, &reviewed).unwrap(), revision + 1);
}
