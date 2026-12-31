use super::*;
use serde_json::{Value, json};

/// Raw release records must be keyed JSON objects with no unknown, duplicate, or invalid fields.
#[test]
fn decode_record_refuses_positional_extra_duplicate_and_invalid_inputs() {
    let cases = [
        (r#"["pcbcraft-library-release/1",{"reason":"other","note":"Note"},"{}"]"#, "expected an object"),
        (r#"["pcbcraft-library-release/1",["other","Note"],"{}"]"#, "expected an object"),
        (r#"{"format":"pcbcraft-library-release/1","change":["other","Note"],"native":"{}"}"#, "expected an object"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":{"other":null},"note":"Note"},"native":"{}"}"#, "expected a string"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":"{}","extra":1}"#, "unknown field"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note","extra":1},"native":"{}"}"#, "unknown field"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"First","note":"Second"},"native":"{}"}"#, "duplicate field"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":"{}","native":"{}"}"#, "duplicate field"),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"typo","note":"Note"},"native":"{}"}"#, "release change reason"),
        (
            r#"{"format":"pcbcraft-library-release/2","change":{"reason":"other","note":"Note"},"native":"{}"}"#,
            "Unsupported library release record format.",
        ),
        (r#"{"format":"pcbcraft-library-release/1","change":{"reason":"other","note":"Note"},"native":""}"#, "cannot be empty"),
    ];
    for (raw, expected) in cases {
        let error = decode_record(raw).err().unwrap();
        assert!(error.contains(expected), "expected {expected:?} in {error:?} for {raw}");
    }
}

/// Release notes must contain only valid Unicode scalar values, matching the offline schema checker.
#[test]
fn decode_record_requires_unicode_scalar_notes() {
    let cases: Vec<(String, bool)> = serde_json::from_str(include_str!("../../../tests/fixtures/library-release-note-escapes.json")).unwrap();
    for (literal, expected) in cases {
        let raw = format!(r#"{{"format":"{RECORD_FORMAT}","change":{{"reason":"other","note":{literal}}},"native":"{{}}"}}"#);
        assert_eq!(decode_record(&raw).is_ok(), expected, "{literal}");
    }
}

/// Pin structural fields and verify the same note cases as the Python schema validator,
/// plus the UTF-8 byte limit on the encoded native content.
#[test]
fn published_schema_matches_decode_record_validation() {
    let schema: Value = serde_json::from_str(include_str!("../../../../../docs/schemas/library-release-v1.schema.json")).unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["format", "change", "native"]));
    assert_eq!(schema["properties"]["format"]["const"], RECORD_FORMAT);

    let change_schema = &schema["properties"]["change"];
    assert_eq!(change_schema["type"], "object");
    assert_eq!(change_schema["additionalProperties"], false);
    assert_eq!(change_schema["required"], json!(["reason", "note"]));

    let all_reasons = [Reason::Specification, Reason::Customer, Reason::ObsolescenceSourcing, Reason::ErrorFix, Reason::Other];
    let runtime_reasons: Vec<Value> = all_reasons.iter().map(|reason| serde_json::to_value(reason).unwrap()).collect();
    assert_eq!(change_schema["properties"]["reason"]["enum"], Value::Array(runtime_reasons));

    let note_schema = &change_schema["properties"]["note"];
    assert_eq!(note_schema["type"], "string");
    assert_eq!(note_schema["minLength"], 1);
    assert_eq!(note_schema["maxLength"], MAX_NOTE_CHARS);

    let native_schema = &schema["properties"]["native"];
    assert_eq!(native_schema["type"], "string");
    assert_eq!(native_schema["minLength"], 1);
    assert!(native_schema.get("maxLength").is_none(), "native limit is in bytes, not characters");
    assert!(native_schema["description"].as_str().unwrap().contains(&super::super::sources::MAX_FILE_BYTES.to_string()));

    let notes: Vec<(String, bool)> = serde_json::from_str(include_str!("../../../tests/fixtures/library-release-notes.json")).unwrap();
    let bounds = [("é".repeat(MAX_NOTE_CHARS), true), ("é".repeat(MAX_NOTE_CHARS + 1), false)];
    for (note, expected) in notes.into_iter().chain(bounds) {
        let raw = serde_json::to_string(&json!({
            "format": RECORD_FORMAT,
            "change": {"reason": "specification", "note": note},
            "native": "{}"
        }))
        .unwrap();
        assert_eq!(decode_record(&raw).is_ok(), expected, "unexpected decoding result for note {note:?}");
        assert_eq!(Change { reason: Reason::Specification, note }.validate().is_ok(), expected);
    }

    // Multi-byte UTF-8 under MAX_FILE_BYTES chars but over MAX_FILE_BYTES bytes is refused.
    let multibyte_over_bytes = "é".repeat(super::super::sources::MAX_FILE_BYTES / 2 + 1);
    assert!(multibyte_over_bytes.chars().count() < super::super::sources::MAX_FILE_BYTES);
    assert!(multibyte_over_bytes.len() > super::super::sources::MAX_FILE_BYTES);
    let change = Change { reason: Reason::Other, note: "Note".into() };
    let encode_error = change.encode_record(&multibyte_over_bytes).unwrap_err();
    assert!(encode_error.contains("exceeds the source file limit"), "{encode_error}");
    let raw_over = serde_json::to_string(&json!({
        "format": RECORD_FORMAT,
        "change": {"reason": "other", "note": "Note"},
        "native": multibyte_over_bytes
    }))
    .unwrap();
    let decode_error = decode_record(&raw_over).unwrap_err();
    assert!(decode_error.contains("exceeds the source file limit"), "{decode_error}");
}
