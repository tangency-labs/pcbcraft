//! Release metadata that can be captured before a checker runs. It is not checker evidence.
use serde::{Deserialize, Serialize, de};
use std::{fmt, marker::PhantomData};

/// A revision carries one explicit author-selected reason instead of inferring it from a diff.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Reason {
    Specification,
    Customer,
    ObsolescenceSourcing,
    ErrorFix,
    Other,
}

impl Reason {
    /// Human-readable publisher reason for review and refusal messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Specification => "Specification",
            Self::Customer => "Customer",
            Self::ObsolescenceSourcing => "Obsolescence / sourcing",
            Self::ErrorFix => "Error fix",
            Self::Other => "Other",
        }
    }
}

impl TryFrom<String> for Reason {
    type Error = &'static str;

    /// Accept the five published string spellings, not externally tagged objects.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "specification" => Ok(Self::Specification),
            "customer" => Ok(Self::Customer),
            "obsolescence_sourcing" => Ok(Self::ObsolescenceSourcing),
            "error_fix" => Ok(Self::ErrorFix),
            "other" => Ok(Self::Other),
            _ => Err("release change reason must be specification, customer, obsolescence_sourcing, error_fix or other"),
        }
    }
}

/// Immutable descriptive metadata for a single native revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub reason: Reason,
    pub note: String,
}

const RECORD_FORMAT: &str = "pcbcraft-library-release/1";
const RECORD_FORMAT_PREFIX: &str = "pcbcraft-library-release/";
const MAX_NOTE_CHARS: usize = 1024;
/// An explicit opted-in source record, stored atomically with the exact native document.
pub(crate) const SUFFIX: &str = ".pcrelease.json";

/// A record that must be a keyed object, never the positional sequence a derived struct also reads.
/// The key stream still reaches Serde's missing, duplicate and unknown field checks.
struct Keyed<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Keyed<T> {
    /// Refuse arrays and other non-map shapes before decoding the typed record.
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Object<T> {
            type Value = Keyed<T>;

            /// Describe the only allowed shape.
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            /// Decode the closed typed value directly from its map.
            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Keyed)
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

/// Decode one required record from its keyed object form.
fn keyed<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    Keyed::deserialize(deserializer).map(|Keyed(value)| value)
}

/// Leading or trailing Unicode White_Space or byte-order mark, as in the published schema.
fn is_edge_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    #[serde(deserialize_with = "keyed")]
    change: Change,
    // Keep raw native text. Deserializing it as a JSON Value here could silently collapse
    // duplicate keys and bypass the existing native record's parser and validation rules.
    native: String,
}

impl Change {
    /// Bound authored explanations. An empty, padded or control-bearing note is not a reason.
    pub fn validate(&self) -> Result<(), String> {
        if self.note.trim_matches(is_edge_whitespace) != self.note || self.note.contains(['\u{2028}', '\u{2029}']) {
            return Err(format!("`change note` must be 1 to {MAX_NOTE_CHARS} characters on one line"));
        }
        super::check_text("change note", &self.note, MAX_NOTE_CHARS)
    }

    /// Encode one portable release record for later preparation. This only validates the note
    /// and byte boundary; it does not resolve references, check a drawing or publish any file.
    pub fn encode_record(&self, native: &str) -> Result<String, String> {
        self.validate()?;
        if native.is_empty() {
            return Err("Release record native content cannot be empty.".into());
        }
        if native.len() > super::sources::MAX_FILE_BYTES {
            return Err("Native release content exceeds the source file limit.".into());
        }
        let record = Record { format: RECORD_FORMAT.into(), change: self.clone(), native: native.into() };
        let text = serde_json::to_string(&record).map_err(|error| error.to_string())? + "\n";
        if text.len() > super::sources::MAX_FILE_BYTES {
            return Err("Release record exceeds the source file limit.".into());
        }
        Ok(text)
    }
}

/// Recognize the release family even if the version is unsupported.
fn is_release_format(format: &str) -> bool {
    format.starts_with(RECORD_FORMAT_PREFIX)
}

/// Decode an optional string field while rejecting explicit `null` or non-string values.
fn present_string<'de, D: de::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

/// Unambiguous item identity recovered from a rejected native or release document for diagnostics.
#[derive(Deserialize)]
pub(super) struct RejectedIdentity {
    #[serde(default, deserialize_with = "present_string")]
    pub library: Option<String>,
    pub id: String,
    pub revision: u32,
}

/// Recover the unambiguous native identity for diagnostics only. Skip `change` entirely: an invalid
/// Unicode escape in the note can prevent decoding the wrapper as a JSON value. Refuse duplicate
/// wrapper fields or duplicate `library`, `id`, or `revision` keys instead of picking a winner.
pub(super) fn rejected_identity(file: &str, text: &str) -> Option<RejectedIdentity> {
    if file.ends_with(SUFFIX) {
        #[derive(Deserialize)]
        struct Envelope {
            format: Option<String>,
            native: Option<String>,
        }
        let Keyed(envelope): Keyed<Envelope> = serde_json::from_str(text).ok()?;
        if envelope.format.as_deref().is_some_and(is_release_format) {
            return serde_json::from_str::<Keyed<RejectedIdentity>>(&envelope.native?).ok().map(|Keyed(identity)| identity);
        }
    }
    serde_json::from_str::<Keyed<RejectedIdentity>>(text).ok().map(|Keyed(identity)| identity)
}

/// A suffix is not enough to opt in: older sources could use it for ordinary native items.
/// Probe only the discriminator; the full decoder still reports malformed wrapper fields.
pub(crate) fn decode_source_record(file: &str, text: &str) -> Result<Option<(Change, String)>, String> {
    if !file.ends_with(SUFFIX) {
        return Ok(None);
    }
    #[derive(Deserialize)]
    struct Header {
        format: Option<String>,
    }
    let Keyed(header): Keyed<Header> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if header.format.as_deref().is_some_and(is_release_format) { decode_record(text).map(Some) } else { Ok(None) }
}

/// Unwrap metadata without asserting that the supplied record passed any check. The caller must
/// still pass the returned native bytes to its ordinary typed parser.
pub(crate) fn decode_record(text: &str) -> Result<(Change, String), String> {
    if text.len() > super::sources::MAX_FILE_BYTES {
        return Err("Release record exceeds the source file limit.".into());
    }
    let Keyed(record): Keyed<Record> = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if record.format != RECORD_FORMAT {
        return Err("Unsupported library release record format.".into());
    }
    record.change.validate()?;
    if record.native.is_empty() {
        return Err("Release record native content cannot be empty.".into());
    }
    Ok((record.change, record.native))
}

#[cfg(test)]
mod tests;
