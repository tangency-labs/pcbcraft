//! 3D model records: one geometry file addressed by its content hash, independent of placement.
//! See `docs/design/3d-model-records.md`. Nothing here reads geometry bytes or needs the kernel.
use super::{
    Reference,
    codec::{decode, encode, header},
};
use crate::board::definition::Source;
use serde::{Deserialize, Serialize};

/// Versioned standalone model record format.
pub const MODEL_FORMAT: &str = "pcbcraft-model/1";
/// Largest geometry file a record may describe, in bytes (64 MiB).
pub const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// Largest source-frame origin offset on each axis, in nanometres (100 mm).
pub const MAX_ORIGIN_OFFSET_NM: i64 = 100_000_000;

/// Whether operations may copy the model's bytes into a new file, such as Embed or an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Redistribution {
    Allowed,
    NotAllowed,
    Unknown,
}

/// The only geometry encoding accepted so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeometryKind {
    Step,
}

/// The exact bytes of the geometry file, identified by SHA-256 and size; never by a path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Geometry {
    pub kind: GeometryKind,
    /// 64 lowercase hexadecimal digits.
    pub sha256: String,
    /// 1 to [`MAX_MODEL_BYTES`].
    pub size_bytes: u64,
}

/// The only stored up axis. A Z-up file needs no correction, so `z` is never written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpAxis {
    /// The file's +Y becomes +Z: a point `(x, y, z)` becomes `(x, −z, y)`.
    Y,
}

/// A point in whole nanometres, used for the source-frame origin offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointNm {
    pub x_nm: i64,
    pub y_nm: i64,
    pub z_nm: i64,
}

/// Correction from the file's own frame to the model frame, `F = T(origin_offset) · U`.
/// Only its canonical form is stored: at least one field, a Y up axis and a nonzero offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFrame {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub up_axis: Option<UpAxis>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub origin_offset: Option<PointNm>,
}

/// A library record describing one geometry file. It holds no placement, unit, scale or derived data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRecord {
    pub format: String,
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub license: String,
    pub source: Source,
    pub redistribution: Redistribution,
    pub geometry: Geometry,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub source_frame: Option<SourceFrame>,
}

/// An absent field uses its default. A present field must contain a value of the declared type.
pub(super) fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl ModelRecord {
    /// Read a bounded native record and refuse any non-canonical form rather than repairing it.
    pub fn read(text: &str) -> Result<Self, String> {
        let record: Self = decode(text)?;
        record.validate()?;
        Ok(record)
    }

    /// Its immutable address, independent of source registrations, paths and the geometry hash.
    pub fn reference(&self) -> Reference {
        Reference { library: self.library.clone(), id: self.id.clone(), revision: self.revision }
    }

    /// Check the header, provenance, geometry identity and canonical source frame.
    /// Errors name the offending field; geometry bytes are not read.
    pub fn validate(&self) -> Result<(), String> {
        header(&self.format, MODEL_FORMAT, &self.reference(), &self.name, &self.license)?;
        for (name, text, limit) in [
            ("source kind", &self.source.kind, 64),
            ("source reference", &self.source.reference, 2048),
            ("source locator", &self.source.locator, 1024),
        ] {
            crate::library::check_text(name, text, limit)?;
        }
        let geometry = &self.geometry;
        if geometry.sha256.len() != 64 || !geometry.sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            return Err("`geometry.sha256` must be 64 lowercase hexadecimal digits.".into());
        }
        if !(1..=MAX_MODEL_BYTES).contains(&geometry.size_bytes) {
            return Err(format!("`geometry.size_bytes` must be 1 to {MAX_MODEL_BYTES}, not {}.", geometry.size_bytes));
        }
        if let Some(frame) = &self.source_frame {
            frame.validate()?;
        }
        Ok(())
    }

    /// Write canonical pretty JSON with a final newline after validation.
    pub fn encode(&self) -> Result<String, String> {
        self.validate()?;
        encode(self)
    }
}

impl SourceFrame {
    /// Refuse identity parts that the canonical writer omits, and offsets beyond ±100 mm.
    fn validate(&self) -> Result<(), String> {
        if self.up_axis.is_none() && self.origin_offset.is_none() {
            return Err("`source_frame` is omitted when it is the identity; it cannot be empty.".into());
        }
        if let Some(offset) = &self.origin_offset {
            let axes = [offset.x_nm, offset.y_nm, offset.z_nm];
            if axes == [0, 0, 0] {
                return Err("`source_frame.origin_offset` is omitted when it is zero.".into());
            }
            if axes.iter().any(|value| !(-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(value)) {
                return Err(format!("`source_frame.origin_offset` holds at most ±{MAX_ORIGIN_OFFSET_NM} nm on each axis."));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// A minimal valid record as a JSON value, so tests can change one field at a time.
    fn record() -> Value {
        json!({"format":"pcbcraft-model/1","library":"parts-demo","id":"sot-23","revision":1,"name":"SOT-23 body","license":"CC0-1.0",
            "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"allowed",
            "geometry":{"kind":"step","sha256":format!("{}a", "0".repeat(63)),"size_bytes":1024}})
    }

    /// Reading then writing gives the same canonical text, with and without a source frame.
    #[test]
    fn canonical_records_round_trip_byte_for_byte() {
        let mut framed = record();
        framed["redistribution"] = json!("not_allowed");
        framed["source_frame"] = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-350000}});
        for value in [record(), framed] {
            let model = ModelRecord::read(&value.to_string()).unwrap();
            let text = model.encode().unwrap();
            assert_eq!(ModelRecord::read(&text).unwrap(), model);
            assert_eq!(ModelRecord::read(&text).unwrap().encode().unwrap(), text);
            assert_eq!(model.reference(), Reference { library: "parts-demo".into(), id: "sot-23".into(), revision: 1 });
        }
        // Fields keep the documented order, identity first and the optional frame last.
        let text = ModelRecord::read(&record().to_string()).unwrap().encode().unwrap();
        let order: Vec<_> = ["\"format\"", "\"library\"", "\"name\"", "\"source\"", "\"redistribution\"", "\"geometry\""]
            .iter()
            .map(|field| text.find(field).unwrap())
            .collect();
        assert!(order.is_sorted(), "{text}");
        assert!(text.ends_with("}\n"));
        let model = ModelRecord::read(&record().to_string()).unwrap();
        assert_eq!(model.redistribution, Redistribution::Allowed);
        assert!(model.source_frame.is_none());
    }

    /// Placement, units, scale, derived data and non-canonical frames are refused, not repaired.
    #[test]
    fn non_canonical_or_out_of_range_records_are_refused() {
        let max = MAX_MODEL_BYTES;
        let cases = [
            ("format", json!("pcbcraft-model/2")),
            ("revision", json!(0)),
            ("name", json!(" padded")),
            ("license", json!("")),
            ("placement", json!({"x_nm":0})),
            ("unit", json!("mm")),
            ("scale", json!(1)),
            ("bounds", json!([0, 0, 0])),
            ("redistribution", json!("maybe")),
            ("geometry", json!({"kind":"glb","sha256":"0".repeat(64),"size_bytes":1})),
            ("geometry", json!({"kind":"step","sha256":"A".repeat(64),"size_bytes":1})),
            ("geometry", json!({"kind":"step","sha256":"0".repeat(63),"size_bytes":1})),
            ("geometry", json!({"kind":"step","sha256":"0".repeat(64),"size_bytes":0})),
            ("geometry", json!({"kind":"step","sha256":"0".repeat(64),"size_bytes":max + 1})),
            ("geometry", json!({"kind":"step","sha256":"0".repeat(64),"size_bytes":1,"path":"a.step"})),
            ("source_frame", Value::Null),
            ("source_frame", json!({})),
            ("source_frame", json!({"up_axis":null,"origin_offset":{"x_nm":1,"y_nm":0,"z_nm":0}})),
            ("source_frame", json!({"up_axis":"y","origin_offset":null})),
            ("source_frame", json!({"up_axis":"z"})),
            ("source_frame", json!({"origin_offset":{"x_nm":0,"y_nm":0,"z_nm":0}})),
            ("source_frame", json!({"origin_offset":{"x_nm":MAX_ORIGIN_OFFSET_NM + 1,"y_nm":0,"z_nm":0}})),
            ("source_frame", json!({"origin_offset":{"x_nm":i64::MIN,"y_nm":0,"z_nm":0}})),
            ("source_frame", json!({"origin_offset":{"x_nm":1,"y_nm":0}})),
            ("source_frame", json!({"unit":"mm"})),
        ];
        for (field, value) in cases {
            let mut changed = record();
            changed[field] = value;
            assert!(ModelRecord::read(&changed.to_string()).is_err(), "{changed}");
        }
        let mut limit = record();
        limit["geometry"]["size_bytes"] = json!(max);
        limit["source_frame"] = json!({"origin_offset":{"x_nm":-MAX_ORIGIN_OFFSET_NM,"y_nm":MAX_ORIGIN_OFFSET_NM,"z_nm":0}});
        ModelRecord::read(&limit.to_string()).unwrap();
        assert!(ModelRecord::read(r#"{"format":"pcbcraft-model/1","format":"pcbcraft-model/1"}"#).is_err());
    }
}
