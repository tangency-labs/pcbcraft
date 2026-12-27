//! A package variant's 3D model binding: an exact model record and its alignment, or no body.
//! See `docs/design/3d-model-records.md#binding-to-a-package-variant`. Nothing here resolves the
//! model record or reads geometry; publication checks that the bound record is loaded.
use super::{MAX_ORIGIN_OFFSET_NM, PointNm, Reference, model::present};
use serde::{Deserialize, Serialize};

/// Whole millidegrees in a full turn; each stored rotation axis is below it.
pub const FULL_TURN_MDEG: u32 = 360_000;

/// What a package variant shows in 3D. A package without a binding is unbound, which is a gap.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelBinding {
    /// An exact model revision, placed on the footprint by the alignment.
    Library {
        definition: Reference,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
        alignment: Option<Alignment>,
    },
    /// The package has no body on purpose, such as a fiducial or a test pad. It is complete.
    NoBody {},
}

/// Rotation about the model frame's axes in whole millidegrees, applied intrinsically X, then Y, then Z.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationMdeg {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl RotationMdeg {
    /// The angles of the inverse rotation, in the same intrinsic X, then Y, then Z form, each
    /// in `0..360_000`.
    ///
    /// Imported footprint bodies store the inverse of the native alignment rotation (see
    /// `docs/design/3d-model-records.md`), so this converts between the two in either direction.
    /// A rotation about at most one axis inverts exactly by negating that angle. A compound
    /// rotation is decomposed again and rounded to the nearest millidegree; quarter turns stay
    /// exact. At gimbal lock (Y at ±90°) the result puts the whole turn about X and leaves Z at 0.
    pub fn inverse(self) -> Self {
        let angles = [self.x, self.y, self.z].map(|v| v % 360_000);
        if angles.iter().filter(|v| **v != 0).count() <= 1 {
            let [x, y, z] = angles.map(|v| (360_000 - v) % 360_000);
            return Self { x, y, z };
        }
        let [(sx, cx), (sy, cy), (sz, cz)] = angles.map(sin_cos_mdeg);
        // Rows of M = Rx · Ry · Rz (M[row][column]); the inverse is its transpose, N[r][c] = M[c][r].
        let m = [
            [cy * cz, -cy * sz, sy],
            [cx * sz + sx * sy * cz, cx * cz - sx * sy * sz, -sx * cy],
            [sx * sz - cx * sy * cz, sx * cz + cx * sy * sz, cx * cy],
        ];
        let n = |r: usize, c: usize| m[c][r];
        let cos_y = n(0, 0).hypot(n(0, 1));
        let y = n(0, 2).atan2(cos_y);
        let (x, z) = if cos_y > 1e-12 {
            ((-n(1, 2)).atan2(n(2, 2)), (-n(0, 1)).atan2(n(0, 0)))
        } else {
            // With cos Y = 0 only X ± Z is determined; N[1][0] = sin X · sin Y and N[1][1] = cos X when Z = 0.
            ((n(1, 0) * n(0, 2).signum()).atan2(n(1, 1)), 0.0)
        };
        let [x, y, z] = [x, y, z].map(|radians| (radians.to_degrees() * 1000.0).round() as i64).map(|v| v.rem_euclid(360_000) as u32);
        Self { x, y, z }
    }

    /// Rotation matrix `R(x, y, z) = Rx(x) · Ry(y) · Rz(z)` (intrinsic X, then Y, then Z;
    /// column vectors = images of unit X, Y, Z).
    pub fn to_axes(&self) -> [[f64; 3]; 3] {
        let (sx, cx) = sin_cos_mdeg(self.x % FULL_TURN_MDEG);
        let (sy, cy) = sin_cos_mdeg(self.y % FULL_TURN_MDEG);
        let (sz, cz) = sin_cos_mdeg(self.z % FULL_TURN_MDEG);
        let rx = pcbcraft_geometry::Transform { axes: [[1.0, 0.0, 0.0], [0.0, cx, sx], [0.0, -sx, cx]], translation_nm: [0; 3] };
        let ry = pcbcraft_geometry::Transform { axes: [[cy, 0.0, -sy], [0.0, 1.0, 0.0], [sy, 0.0, cy]], translation_nm: [0; 3] };
        let rz = pcbcraft_geometry::Transform { axes: [[cz, sz, 0.0], [-sz, cz, 0.0], [0.0, 0.0, 1.0]], translation_nm: [0; 3] };
        rx.compose(&ry.compose(&rz)).axes
    }
}

/// Sine and cosine of an angle in millidegrees, exact for quarter turns.
fn sin_cos_mdeg(angle: u32) -> (f64, f64) {
    match angle {
        0 => (0.0, 1.0),
        90_000 => (1.0, 0.0),
        180_000 => (0.0, -1.0),
        270_000 => (-1.0, 0.0),
        _ => (f64::from(angle) * 0.001).to_radians().sin_cos(),
    }
}

/// The binding's placement of the model on the footprint, `A = T(offset) · R(rotation_mdeg)`.
/// Only its canonical form is stored: at least one field, a nonzero offset and a nonzero rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alignment {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub offset: Option<PointNm>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub rotation_mdeg: Option<RotationMdeg>,
}

impl ModelBinding {
    /// Check the exact model reference and the canonical alignment, without resolving the record.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Library { definition, alignment } => {
                definition.validate()?;
                alignment.as_ref().map_or(Ok(()), Alignment::validate)
            }
            Self::NoBody {} => Ok(()),
        }
    }

    /// The bound model record, or `None` for a package with no body.
    pub fn definition(&self) -> Option<&Reference> {
        match self {
            Self::Library { definition, .. } => Some(definition),
            Self::NoBody {} => None,
        }
    }
}

impl Alignment {
    /// Convert this binding alignment into `A = T(offset) · R(rotation_mdeg)` in the footprint's
    /// model frame.
    pub fn to_transform(&self) -> pcbcraft_geometry::Transform {
        let axes = self.rotation_mdeg.map_or(pcbcraft_geometry::Transform::IDENTITY.axes, |r| r.to_axes());
        let translation_nm = self.offset.map_or([0; 3], |o| [o.x_nm, o.y_nm, o.z_nm]);
        pcbcraft_geometry::Transform { axes, translation_nm }
    }

    /// Build the canonical alignment from editor values: zero parts are omitted, and an alignment
    /// with neither part is `None`. Out-of-range values are refused, never clamped.
    pub fn new(offset: PointNm, rotation_mdeg: RotationMdeg) -> Result<Option<Self>, String> {
        let alignment = Self {
            offset: (offset != PointNm { x_nm: 0, y_nm: 0, z_nm: 0 }).then_some(offset),
            rotation_mdeg: (rotation_mdeg != RotationMdeg::default()).then_some(rotation_mdeg),
        };
        if alignment.offset.is_none() && alignment.rotation_mdeg.is_none() {
            return Ok(None);
        }
        alignment.validate()?;
        Ok(Some(alignment))
    }

    /// Refuse parts that the canonical writer omits, offsets beyond ±100 mm and rotations of a full turn or more.
    pub fn validate(&self) -> Result<(), String> {
        if self.offset.is_none() && self.rotation_mdeg.is_none() {
            return Err("`alignment` is omitted when it is zero; it cannot be empty.".into());
        }
        if let Some(offset) = &self.offset {
            let axes = [offset.x_nm, offset.y_nm, offset.z_nm];
            if axes == [0, 0, 0] {
                return Err("`alignment.offset` is omitted when it is zero.".into());
            }
            if axes.iter().any(|value| !(-MAX_ORIGIN_OFFSET_NM..=MAX_ORIGIN_OFFSET_NM).contains(value)) {
                return Err(format!("`alignment.offset` holds at most ±{MAX_ORIGIN_OFFSET_NM} nm on each axis."));
            }
        }
        if let Some(rotation) = &self.rotation_mdeg {
            if *rotation == RotationMdeg::default() {
                return Err("`alignment.rotation_mdeg` is omitted when it is zero.".into());
            }
            if [rotation.x, rotation.y, rotation.z].iter().any(|value| *value >= FULL_TURN_MDEG) {
                return Err(format!("`alignment.rotation_mdeg` holds 0 to {} on each axis.", FULL_TURN_MDEG - 1));
            }
        }
        Ok(())
    }
}

/// Read a typed angle in degrees as whole millidegrees within one turn. An optional sign, a
/// decimal number with at most three decimals and an optional `°` are accepted; a negative angle
/// or one of a turn or more is reduced into 0 to 359.999°. Blank text is zero.
pub fn parse_rotation_degrees(text: &str) -> Result<u32, String> {
    let text = text.trim();
    let number = text.strip_suffix('°').unwrap_or(text).trim_end();
    if number.is_empty() {
        return Ok(0);
    }
    let invalid = || format!("{text:?} is not an angle in degrees with at most three decimals.");
    let (negative, digits) = match number.as_bytes()[0] {
        b'-' => (true, &number[1..]),
        b'+' => (false, &number[1..]),
        _ => (false, number),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty()
        || fraction.len() > 3
        || whole.len() > 9
        || !whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let whole: i64 = if whole.is_empty() { 0 } else { whole.parse().map_err(|_| invalid())? };
    let fraction: i64 = if fraction.is_empty() { 0 } else { format!("{fraction:0<3}").parse().map_err(|_| invalid())? };
    let mdeg = whole * 1000 + fraction;
    let mdeg = if negative { -mdeg } else { mdeg };
    u32::try_from(mdeg.rem_euclid(i64::from(FULL_TURN_MDEG))).map_err(|_| invalid())
}

/// Write whole millidegrees as editable degrees without trailing zeros, such as `90` or `12.5`.
pub fn format_rotation_degrees(mdeg: u32) -> String {
    let (whole, fraction) = (mdeg / 1000, mdeg % 1000);
    if fraction == 0 { whole.to_string() } else { format!("{whole}.{fraction:03}").trim_end_matches('0').to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Bindings read their canonical JSON and refuse the forms the writer never produces.
    #[test]
    fn bindings_are_canonical_and_bounded() {
        let reference = json!({"library":"basic-components","id":"sot-23","revision":1});
        let bound: ModelBinding = serde_json::from_value(json!({"kind":"library","definition":reference,
            "alignment":{"offset":{"x_nm":0,"y_nm":0,"z_nm":-350000},"rotation_mdeg":{"x":0,"y":0,"z":90000}}}))
        .unwrap();
        bound.validate().unwrap();
        assert_eq!(bound.definition().unwrap().id, "sot-23");
        let none: ModelBinding = serde_json::from_value(json!({"kind":"no_body"})).unwrap();
        assert_eq!((none.definition(), serde_json::to_value(&none).unwrap()), (None, json!({"kind":"no_body"})));
        for refused in [
            json!({"kind":"no_body","definition":reference}),
            json!({"kind":"library"}),
            json!({"kind":"library","definition":reference,"alignment":null}),
            json!({"kind":"library","definition":reference,"scale":1}),
            json!({"kind":"step","definition":reference}),
            json!({"kind":"library","definition":reference,"alignment":{"offset":{"x_nm":1,"y_nm":0}}}),
            json!({"kind":"library","definition":reference,"alignment":{"rotation_mdeg":{"x":0,"y":0,"z":-1}}}),
        ] {
            assert!(serde_json::from_value::<ModelBinding>(refused.clone()).is_err(), "{refused}");
        }
        for refused in [
            json!({}),
            json!({"offset":{"x_nm":0,"y_nm":0,"z_nm":0}}),
            json!({"rotation_mdeg":{"x":0,"y":0,"z":0}}),
            json!({"rotation_mdeg":{"x":360000,"y":0,"z":0}}),
            json!({"offset":{"x_nm":MAX_ORIGIN_OFFSET_NM + 1,"y_nm":0,"z_nm":0}}),
            json!({"offset":{"x_nm":i64::MIN,"y_nm":0,"z_nm":0}}),
        ] {
            let binding = ModelBinding::Library {
                definition: serde_json::from_value(reference.clone()).unwrap(),
                alignment: Some(serde_json::from_value(refused.clone()).unwrap()),
            };
            assert!(binding.validate().is_err(), "{refused}");
        }
    }

    /// Editor values become the canonical alignment, with zero parts omitted.
    #[test]
    fn editor_alignment_omits_zero_parts() {
        let zero = PointNm { x_nm: 0, y_nm: 0, z_nm: 0 };
        let turn = RotationMdeg { x: 0, y: 0, z: 90_000 };
        assert_eq!(Alignment::new(zero, RotationMdeg::default()), Ok(None));
        assert_eq!(Alignment::new(zero, turn), Ok(Some(Alignment { offset: None, rotation_mdeg: Some(turn) })));
        let lifted = PointNm { z_nm: 1, ..zero };
        assert_eq!(Alignment::new(lifted, RotationMdeg::default()), Ok(Some(Alignment { offset: Some(lifted), rotation_mdeg: None })));
        assert!(Alignment::new(PointNm { x_nm: MAX_ORIGIN_OFFSET_NM + 1, ..zero }, turn).is_err());
        assert!(Alignment::new(zero, RotationMdeg { x: FULL_TURN_MDEG, ..turn }).is_err());
    }

    /// Typed degrees are exact to the millidegree and reduced into one turn.
    #[test]
    fn rotation_degrees_parse_exactly() {
        for (text, mdeg) in
            [("", 0), ("90", 90_000), (" 12.5° ", 12_500), ("-90", 270_000), ("360", 0), ("+0.001", 1), (".5", 500), ("719.999", 359_999)]
        {
            assert_eq!(parse_rotation_degrees(text), Ok(mdeg), "{text}");
        }
        for text in ["abc", "1.0001", "1e3", "-", ".", "1.2.3", "9999999999", "90 deg"] {
            assert!(parse_rotation_degrees(text).is_err(), "{text}");
        }
        for mdeg in [0, 1, 500, 12_500, 90_000, 359_999] {
            assert_eq!(parse_rotation_degrees(&format_rotation_degrees(mdeg)), Ok(mdeg));
        }
        assert_eq!(format_rotation_degrees(12_500), "12.5");
    }
}
