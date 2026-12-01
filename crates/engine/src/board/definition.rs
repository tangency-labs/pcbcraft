//! Original native footprint definitions, pinned independently from symbol graphics and placements.
use crate::schematic::{Point, TextAlign};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{collections::BTreeSet, sync::Arc};

#[cfg(test)]
thread_local! {
    static PADSTACK_SCAN_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_padstack_scan_visits() -> usize {
    PADSTACK_SCAN_VISITS.replace(0)
}

/// Stable identity of an immutable library item revision; paths and labels are only locators.
pub(crate) type Key = (String, String, u32);
pub(crate) const MAX_OFFSET_NM: i64 = 100_000_000;
/// Most pads in one footprint: a full 32 x 32 ball grid array.
pub(crate) const MAX_PADS: usize = 1024;
/// Most parameterized artwork objects in one footprint.
pub(crate) const MAX_ARTWORK: usize = 256;
pub(crate) const LEGACY_FORMAT: &str = "pcbcraft-footprint/1";
pub(crate) const NPTH_FORMAT: &str = "pcbcraft-footprint/4";
const SLOT_FORMAT: &str = "pcbcraft-footprint/5";
/// Historical format for any supported mix of holes, without an orientation statement.
pub(crate) const MIXED_HOLES_FORMAT: &str = "pcbcraft-footprint/6";
/// Historical format for mixed holes, optional orientation, and artwork-only footprints.
pub(crate) const ORIENTATION_FORMAT: &str = "pcbcraft-footprint/7";
/// Format for definitions with at least one distinct opposite-side copper land.
pub(crate) const PADSTACK_FORMAT: &str = "pcbcraft-footprint/8";
/// General per-layer copper lands and independent process apertures.
pub(crate) const LAYER_PADSTACK_FORMAT: &str = "pcbcraft-footprint/9";
/// Native format for newly authored footprints, including optional courtyard metadata.
pub(crate) const CURRENT_FORMAT: &str = "pcbcraft-footprint/15";
/// Highest courtyard height above the board surface that a footprint may record: 100 mm.
pub(crate) const MAX_HEIGHT_NM: i64 = MAX_OFFSET_NM;
/// Every native footprint format this build reads, oldest first.
pub(crate) const FORMATS: [&str; 8] =
    [LEGACY_FORMAT, NPTH_FORMAT, SLOT_FORMAT, MIXED_HOLES_FORMAT, ORIENTATION_FORMAT, PADSTACK_FORMAT, LAYER_PADSTACK_FORMAT, CURRENT_FORMAT];
const MAX_MECHANICAL_HOLES: usize = 128;
pub(crate) const BASIC_COMPONENT_IDS: [&str; 18] = [
    "resistor-0402",
    "resistor-0603",
    "capacitor-0402",
    "capacitor-0603",
    "led-0402",
    "sot23",
    "header-1x02-254",
    "resistor-0805",
    "resistor-1206",
    "soic8",
    "sot563",
    "sot323",
    "sod123",
    "header-1x03-254",
    "header-1x04-254",
    "header-1x06-254",
    "header-1x08-254",
    "header-2x03-254",
];
const BASIC_COMPONENTS: [&str; 18] = [
    include_str!("../../../../libraries/basic-components/footprints/resistor-0402.json"),
    include_str!("../../../../libraries/basic-components/footprints/resistor-0603.json"),
    include_str!("../../../../libraries/basic-components/footprints/capacitor-0402.json"),
    include_str!("../../../../libraries/basic-components/footprints/capacitor-0603.json"),
    include_str!("../../../../libraries/basic-components/footprints/led-0402.json"),
    include_str!("../../../../libraries/basic-components/footprints/sot23.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x02-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/resistor-0805.json"),
    include_str!("../../../../libraries/basic-components/footprints/resistor-1206.json"),
    include_str!("../../../../libraries/basic-components/footprints/soic8.json"),
    include_str!("../../../../libraries/basic-components/footprints/sot563.json"),
    include_str!("../../../../libraries/basic-components/footprints/sot323.json"),
    include_str!("../../../../libraries/basic-components/footprints/sod123.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x03-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x04-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x06-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x08-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-2x03-254.json"),
];

/// A physical land relative to its footprint origin. Surface lands bind to the component
/// side; plated through-hole lands bind to all copper and carry one circular or obround hole.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RectPad {
    pub number: String,
    pub center: Point,
    pub width_nm: i64,
    pub height_nm: i64,
    pub rotation: u16,
    pub shape: PadShape,
    pub copper: CopperBinding,
    /// Physical corner radius; omitted/zero for rectangles and circular lands.
    #[serde(default, skip_serializing_if = "zero")]
    pub corner_radius_nm: i64,
    /// Diameter of a circular plated drill; present only for all-copper through-hole lands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drill_nm: Option<i64>,
    /// Finished plated obround hole, anchored at the pad centre and independent of the land.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present_slot")]
    pub plated_slot: Option<super::slot::PlatedSlot>,
    /// Concentric land on the side opposite mounting, for a circular plated hole.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::padstack::present_land")]
    pub opposite_copper: Option<super::padstack::LandGeometry>,
    /// Optional per-layer copper and process aperture overrides.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub pad_stack: Option<Box<super::padstack::PadStack>>,
}

/// A slot field must contain actual slot geometry; omit the field for other pad types.
fn present_slot<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<super::slot::PlatedSlot>, D::Error> {
    super::slot::PlatedSlot::deserialize(deserializer).map(Some)
}

/// Keep the original rectangle-only JSON encoding when no physical rounding is requested.
fn zero(value: &i64) -> bool {
    *value == 0
}

/// Shapes supported by this schema. Unsupported kinds fail instead of becoming marker geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PadShape {
    Rectangle,
    RoundedRectangle,
    Circle,
    Oval,
}

/// Copper binding distinguishes a component-side surface land from a plated through-hole land.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopperBinding {
    ComponentSide,
    AllCopper,
}

/// Technical graphics are kept separate from copper and retain their physical layer purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicPurpose {
    Fabrication,
    Silkscreen,
    Courtyard,
}

/// A technical graphic retains its layer role and parameterized geometry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artwork {
    pub purpose: GraphicPurpose,
    pub graphic: crate::library_graphics::Graphic,
    /// Lowest height the part occupies inside a courtyard, above the board surface. Absent
    /// means the board surface. Only courtyard artwork may carry a height.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_height_nm")]
    pub height_min_nm: Option<i64>,
    /// Highest height the part occupies inside a courtyard. Absent means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_height_nm")]
    pub height_max_nm: Option<i64>,
}

impl Artwork {
    /// Artwork with no height band, which keeps the format and bytes it had before bands existed.
    pub fn new(purpose: GraphicPurpose, graphic: crate::library_graphics::Graphic) -> Self {
        Self { purpose, graphic, height_min_nm: None, height_max_nm: None }
    }

    /// The vertical space this artwork claims, defaulting to the whole space above the board.
    pub fn height_band(&self) -> HeightBand {
        HeightBand::from_bounds(self.height_min_nm, self.height_max_nm)
    }

    /// Whether either height bound is recorded.
    pub fn has_height(&self) -> bool {
        self.height_min_nm.is_some() || self.height_max_nm.is_some()
    }
}

/// Accept `null`, JSON integers, and mathematically integral JSON numbers (such as
/// `1000000.0` or `1e6`) to match JSON Schema Draft 2020-12 integer semantics while keeping
/// canonical `i64` storage and integer-only serialization. Fractional and non-numeric values
/// are refused at decode; out-of-range integers fail height validation with its range error.
fn optional_height_nm<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptionVisitor;

    impl<'de> de::Visitor<'de> for OptionVisitor {
        type Value = Option<i64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an optional integral nanometer height")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(HeightIntVisitor).map(Some)
        }
    }

    struct HeightIntVisitor;

    impl<'de> de::Visitor<'de> for HeightIntVisitor {
        type Value = i64;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an integral nanometer height")
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
            Ok(value)
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
            i64::try_from(value).map_err(|_| E::custom("courtyard heights must be between 0 and 100 mm"))
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
            const MAX_EXACT_INT: f64 = 9_007_199_254_740_992.0;
            if !value.is_finite() || value.fract() != 0.0 {
                return Err(E::invalid_type(de::Unexpected::Float(value), &self));
            }
            if !(-MAX_EXACT_INT..=MAX_EXACT_INT).contains(&value) {
                return Err(E::custom("courtyard heights must be between 0 and 100 mm"));
            }
            Ok(value as i64)
        }
    }

    deserializer.deserialize_option(OptionVisitor)
}

/// Heights are only meaningful on courtyards, must lie between the board surface and
/// [`MAX_HEIGHT_NM`], and the minimum must not exceed the maximum.
fn validate_courtyard_height(purpose: GraphicPurpose, min: Option<i64>, max: Option<i64>) -> Result<(), String> {
    if min.is_none() && max.is_none() {
        return Ok(());
    }
    if purpose != GraphicPurpose::Courtyard {
        return Err("only courtyard graphics may carry a height band".into());
    }
    if [min, max].into_iter().flatten().any(|height| !(0..=MAX_HEIGHT_NM).contains(&height)) {
        return Err("courtyard heights must be between 0 and 100 mm".into());
    }
    if let (Some(min), Some(max)) = (min, max)
        && min > max
    {
        return Err("courtyard minimum height must not exceed its maximum height".into());
    }
    Ok(())
}

/// A vertical extent above the board surface, in nanometers. `max_nm` of `None` is unlimited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeightBand {
    pub min_nm: i64,
    pub max_nm: Option<i64>,
}

impl HeightBand {
    fn from_bounds(min: Option<i64>, max: Option<i64>) -> Self {
        Self { min_nm: min.unwrap_or(0), max_nm: max }
    }

    /// Whether the band is the default from the board surface up without limit.
    pub fn is_default(self) -> bool {
        self == Self::default()
    }

    /// Two bands conflict when they share a height interval of positive thickness. Bands
    /// that only touch, such as a part ending where another begins, leave room for both, and
    /// a flat band (equal bounds) has no thickness to share.
    pub fn meets(self, other: Self) -> bool {
        let low = self.min_nm.max(other.min_nm);
        let high = match (self.max_nm, other.max_nm) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        high.is_none_or(|high| low < high)
    }

    /// The smallest band containing both, used when several outlines are compared together.
    pub fn union(self, other: Self) -> Self {
        let max_nm = match (self.max_nm, other.max_nm) {
            (Some(a), Some(b)) => Some(a.max(b)),
            _ => None,
        };
        Self { min_nm: self.min_nm.min(other.min_nm), max_nm }
    }

    /// Describe the band in millimeters, for example `0 to 1.2 mm` or `from 2 mm up`.
    pub fn describe(self) -> String {
        match self.max_nm {
            Some(max) => format!("{} to {} mm", millimeters(self.min_nm), millimeters(max)),
            None => format!("from {} mm up", millimeters(self.min_nm)),
        }
    }
}

/// Exact decimal millimeters for a nanometer length, without trailing zeros.
fn millimeters(nm: i64) -> String {
    let sign = if nm < 0 { "-" } else { "" };
    let (whole, fraction) = (nm.unsigned_abs() / 1_000_000, nm.unsigned_abs() % 1_000_000);
    if fraction == 0 {
        format!("{sign}{whole}")
    } else {
        let digits = format!("{fraction:06}");
        format!("{sign}{whole}.{}", digits.trim_end_matches('0'))
    }
}

/// One unfilled rectangle with physical dimensions and local orientation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicRect {
    pub purpose: GraphicPurpose,
    pub center: Point,
    pub width_nm: i64,
    pub height_nm: i64,
    pub rotation: u16,
    /// Lowest occupied height of a courtyard rectangle; absent means the board surface.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_height_nm")]
    pub height_min_nm: Option<i64>,
    /// Highest occupied height of a courtyard rectangle; absent means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "optional_height_nm")]
    pub height_max_nm: Option<i64>,
}

impl GraphicRect {
    /// The vertical space this rectangle claims when used as a courtyard.
    pub fn height_band(&self) -> HeightBand {
        HeightBand::from_bounds(self.height_min_nm, self.height_max_nm)
    }

    /// Whether either height bound is recorded.
    pub fn has_height(&self) -> bool {
        self.height_min_nm.is_some() || self.height_max_nm.is_some()
    }
}

/// A physical silkscreen centerline. Ink width and pad clearance come from board settings.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SilkPath {
    pub points: Vec<Point>,
    pub closed: bool,
}

/// Original geometry records its numeric reference without importing vendor artwork or files.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: String,
    pub reference: String,
    pub locator: String,
}

/// A circular, non-plated through hole in local footprint coordinates. It has no
/// copper land, pad number or terminal. Its diameter is the finished opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CircularNpth {
    pub center: Point,
    pub diameter_nm: i64,
}

impl CircularNpth {
    /// Bound the centre and finished diameter to the same envelope as existing footprint geometry.
    fn valid(self) -> bool {
        rectangle(self.center, self.diameter_nm, self.diameter_nm, 0)
    }
}

/// Absence is the only encoding for an empty list. In particular, older formats
/// must not accept a `non_plated_holes` field disguised as an empty array.
fn nonempty_mechanical_holes<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<CircularNpth>, D::Error> {
    let holes = Vec::<CircularNpth>::deserialize(deserializer)?;
    if !(1..=MAX_MECHANICAL_HOLES).contains(&holes.len()) {
        return Err(serde::de::Error::custom("expected 1–128 non-plated holes"));
    }
    Ok(holes)
}

/// Absence is the only encoding for `false`. In particular, older formats
/// and symbol drafts must not accept a `courtyard_required` field disguised as `false`.
pub(crate) fn present_true<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    if bool::deserialize(deserializer)? { Ok(true) } else { Err(serde::de::Error::custom("omit courtyard_required when false")) }
}

/// A bounded physical footprint definition independent of any schematic component.
/// It is pinned in the project at an exact library/item/revision and opens offline.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FootprintDefinition {
    pub format: String,
    pub library: String,
    pub id: String,
    pub revision: u32,
    pub name: String,
    pub license: String,
    pub source: Source,
    pub pads: Vec<RectPad>,
    /// Authored mechanical openings, separate from the electrical pad namespace.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty_mechanical_holes")]
    pub non_plated_holes: Vec<CircularNpth>,
    pub graphics: Vec<GraphicRect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artwork: Vec<Artwork>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub silkscreen: Vec<SilkPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Optional local displacement of the default reference from the automatic anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_offset: Option<Point>,
    /// Optional assembly orientation statement, supported by formats 7, 8, 9 and the current format.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "orientation_object")]
    pub orientation: Option<Orientation>,
    /// The library check reports this footprint when it has pads but no courtyard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", deserialize_with = "present_true")]
    pub courtyard_required: bool,
}

/// How a package is meant to sit on the board for assembly. `polarized` says that turning the
/// part by a half turn changes its function, `pin_1` names the pad an assembler aligns with the
/// part's pin 1 mark, and `zero` states that the drawn rotation is the IPC-7351 zero component
/// orientation (IPC-7351, section 16).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Orientation {
    pub polarized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::reference::present")]
    pub pin_1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "zero_orientation")]
    pub zero: Option<ZeroOrientation>,
}

/// Accept a present orientation only as a map. A derived struct alone also accepts positional
/// arrays in JSON; the named-field footprint contract does not.
fn orientation_object<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Orientation>, D::Error> {
    struct Object;
    impl<'de> serde::de::Visitor<'de> for Object {
        type Value = Orientation;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an orientation object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Orientation, M::Error> {
            Orientation::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Object).map(Some)
}

/// The zero-orientation conventions a definition can state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ZeroOrientation {
    #[serde(rename = "ipc-7351")]
    Ipc7351,
}

/// Read the supported convention as a string, not as an externally tagged enum object.
fn zero_orientation<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<ZeroOrientation>, D::Error> {
    let name = String::deserialize(deserializer)?;
    match name.as_str() {
        "ipc-7351" => Ok(Some(ZeroOrientation::Ipc7351)),
        _ => Err(serde::de::Error::unknown_variant(&name, &["ipc-7351"])),
    }
}

/// Validate portable identity segments before using them in a native relative filename.
pub(crate) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// Bound a single-line metadata value, rejecting empty, padded or control-bearing fields.
fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.trim() == value && !value.chars().any(char::is_control)
}

/// Bound local rectangle geometry so rotation and translation cannot overflow board coordinates.
pub(super) fn rectangle(center: Point, width: i64, height: i64, rotation: u16) -> bool {
    (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&center.x_nm)
        && (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&center.y_nm)
        && (1..=MAX_OFFSET_NM).contains(&width)
        && (1..=MAX_OFFSET_NM).contains(&height)
        && rotation < 360
}

impl RectPad {
    /// Get the reusable shape shared by simple pads and individual padstack lands.
    pub fn land(&self) -> super::padstack::LandGeometry {
        super::padstack::LandGeometry {
            width_nm: self.width_nm,
            height_nm: self.height_nm,
            rotation: self.rotation,
            shape: self.shape,
            corner_radius_nm: self.corner_radius_nm,
        }
    }

    /// Resolve the authored local land on the mounting face, including deliberate omissions.
    pub fn mounting_land(&self) -> Option<super::padstack::OffsetLand> {
        use super::padstack::{CopperSelector, LayerFeature, OffsetLand};
        match self.pad_stack.as_ref().and_then(|stack| stack.copper.iter().find(|entry| entry.layer == CopperSelector::Mounting)) {
            Some(entry) => match entry.feature {
                LayerFeature::Shape { land } => Some(land),
                LayerFeature::Omitted => None,
            },
            None => Some(OffsetLand { geometry: self.land(), offset: Point { x_nm: 0, y_nm: 0 } }),
        }
    }

    /// Carry a saved opposite-face land into the general per-layer editor model.
    pub fn adopt_legacy_stack(&mut self) {
        use super::padstack::{CopperOverride, CopperSelector, LayerFeature, OffsetLand, PadStack};
        // Keep an invalid mixed representation intact so native validation can reject it.
        if self.pad_stack.is_none()
            && let Some(geometry) = self.opposite_copper.take()
        {
            self.pad_stack = Some(Box::new(PadStack {
                copper: vec![CopperOverride {
                    layer: CopperSelector::Opposite,
                    feature: LayerFeature::Shape { land: OffsetLand { geometry, offset: Point { x_nm: 0, y_nm: 0 } } },
                }],
                ..PadStack::default()
            }));
        }
    }

    /// Require a supported land and exactly one enclosed hole on each plated through-hole pad.
    pub(crate) fn valid(&self) -> bool {
        let land = self.land();
        if let Some(stack) = &self.pad_stack
            && (self.opposite_copper.is_some() || !stack.valid(self.center, self.copper, self.drill_nm, self.plated_slot.is_some()))
        {
            return false;
        }
        match (self.copper, self.drill_nm, self.plated_slot, self.opposite_copper) {
            (CopperBinding::ComponentSide, None, None, None) => land.valid(self.center),
            // Keep the authored-dimension check for uniform pads saved by older versions.
            (CopperBinding::AllCopper, Some(diameter), None, None) => {
                land.valid(self.center) && diameter > 0 && diameter < self.width_nm.min(self.height_nm)
            }
            (CopperBinding::AllCopper, Some(diameter), None, Some(opposite)) => {
                opposite != land && super::padstack::PlatedPadStack::new(self.center, land, Some(opposite), diameter).is_ok()
            }
            (CopperBinding::AllCopper, None, Some(slot), None) => land.valid(self.center) && self.encloses_slot(slot),
            _ => false,
        }
    }

    /// Copper must enclose the complete opening, not only its width. Positive but small
    /// rings are permitted here and reported by the board's annular-ring rule.
    fn encloses_slot(&self, slot: super::slot::PlatedSlot) -> bool {
        let land =
            super::geometry::Contour::pad(self.center, self.local_corners(), self.shape, self.corner_radius_nm, (self.width_nm, self.height_nm));
        slot.resolve(self.center, 0, false).is_some_and(|hole| hole.annular_ring_nm(&land) > 0.)
    }

    /// Resolve the land's bounding corners in footprint coordinates. Use on validated pads.
    pub fn local_corners(&self) -> [Point; 4] {
        self.land().local_corners(self.center)
    }
}

impl FootprintDefinition {
    /// Resolve generated reference strokes in local coordinates for editing and fabrication.
    /// Apply both the library default and the placement displacement before clipping to copper.
    pub fn reference_paths(&self, text: &str, style: super::silkscreen::Settings, offset: Point) -> Vec<Vec<Point>> {
        self.reference_paths_with(text, style, offset, None, self.pads.iter())
    }

    /// Apply local print overrides at the reference anchor before footprint mirroring and rotation.
    /// Visibility affects only generated ink; component identity and the physical pads remain separate.
    pub(crate) fn reference_paths_with<'a>(
        &self,
        text: &str,
        style: super::silkscreen::Settings,
        offset: Point,
        appearance: Option<&super::reference::Text>,
        pads: impl Iterator<Item = &'a RectPad> + Clone,
    ) -> Vec<Vec<Point>> {
        let (paths, style) = self.reference_layout(text, style, offset, appearance, pads.clone());
        super::silkscreen::clipped(paths, pads, style)
    }

    /// Resolve the generated reference for the editor preview without clipping it to copper, so
    /// the full text stays visible while it is positioned. Also report whether `style`'s pad
    /// clearance would trim part of a stroke (#613); fabrication output keeps the clipped paths.
    pub fn reference_preview(&self, text: &str, style: super::silkscreen::Settings, offset: Point) -> (Vec<Vec<Point>>, bool) {
        let (paths, style) = self.reference_layout(text, style, offset, None, self.pads.iter());
        let length = |paths: &[Vec<Point>]| -> f64 {
            paths
                .iter()
                .flat_map(|path| path.windows(2))
                .map(|pair| ((pair[1].x_nm - pair[0].x_nm) as f64).hypot((pair[1].y_nm - pair[0].y_nm) as f64))
                .sum()
        };
        let full = length(&paths);
        // Clipping only removes ink; a shortfall beyond rounding means a stroke was trimmed.
        let trimmed = full - length(&super::silkscreen::clipped(paths.clone(), self.pads.iter(), style)) > 1.;
        (paths, trimmed)
    }

    /// Lay out the generated reference in local coordinates before copper clipping, returning the
    /// paths with the stroke style resolved for the reference text. Hidden text or an invalid
    /// offset yields no paths.
    fn reference_layout<'a>(
        &self,
        text: &str,
        style: super::silkscreen::Settings,
        offset: Point,
        appearance: Option<&super::reference::Text>,
        pads: impl Iterator<Item = &'a RectPad>,
    ) -> (Vec<Vec<Point>>, super::silkscreen::Settings) {
        let appearance = super::reference::Resolved::new(Some(self), text, style, appearance);
        if !appearance.visible {
            return (Vec::new(), style);
        }
        let outline_stroke_nm = style.stroke_width_nm;
        let style =
            super::silkscreen::Settings { text_height_nm: appearance.size.height_nm, stroke_width_nm: appearance.size.stroke_width_nm, ..style };
        if !super::valid_reference_offset(offset) {
            return (Vec::new(), style);
        }
        let default = self.reference_offset.unwrap_or(super::DEFAULT_REFERENCE_OFFSET);
        if !super::valid_reference_offset(default) {
            return (Vec::new(), style);
        }
        let top_pad = pads
            .filter_map(|pad| {
                let land = pad.mounting_land()?;
                Some(land.center(pad.center)?.y_nm - land.geometry.width_nm.max(land.geometry.height_nm) / 2)
            })
            .min()
            .unwrap_or(0);
        let top_line = self.silkscreen.iter().flat_map(|path| &path.points).map(|p| p.y_nm - outline_stroke_nm / 2).min().unwrap_or(top_pad);
        let lettering = if appearance.font == "pcbcraft-technical-1" { super::silkscreen::lettering } else { super::silkscreen::legacy_lettering };
        let mut paths = lettering(&appearance.text, 0, style);
        let bottom = paths.iter().flatten().map(|p| p.y_nm).max().unwrap_or(0) + (style.stroke_width_nm + 1) / 2;
        let align = match appearance.align {
            TextAlign::Start => paths.iter().flatten().map(|p| p.x_nm).min().unwrap_or(0) - style.stroke_width_nm / 2,
            TextAlign::Middle => 0,
            TextAlign::End => paths.iter().flatten().map(|p| p.x_nm).max().unwrap_or(0) + (style.stroke_width_nm + 1) / 2,
        };
        let y = top_pad.min(top_line) - style.pad_clearance_nm;
        for point in paths.iter_mut().flatten() {
            let (x, local_y) = super::rotate(point.x_nm - align, point.y_nm - bottom, appearance.rotation);
            point.x_nm = x + default.x_nm + offset.x_nm;
            point.y_nm = local_y + default.y_nm + y + offset.y_nm;
        }
        (paths, style)
    }

    /// Return the exact identity used by placements and pinned project copies.
    pub(crate) fn key(&self) -> Key {
        (self.library.clone(), self.id.clone(), self.revision)
    }

    /// Check the exact library/item/revision identity independently of metadata and geometry.
    pub(crate) fn has_valid_identity(&self) -> bool {
        valid_id(&self.library) && valid_id(&self.id) && self.revision != 0
    }

    /// Report actual slot geometry for fabrication and clipboard feature checks.
    pub(crate) fn has_plated_slots(&self) -> bool {
        self.pads.iter().any(|pad| pad.plated_slot.is_some())
    }

    /// Whether the definition records a courtyard height band or requires a courtyard.
    pub(crate) fn has_height_content(&self) -> bool {
        self.courtyard_required || self.artwork.iter().any(Artwork::has_height) || self.graphics.iter().any(GraphicRect::has_height)
    }

    /// Whether any courtyard outline is drawn, as a rectangle or as artwork.
    pub fn has_courtyard(&self) -> bool {
        self.graphics.iter().any(|graphic| graphic.purpose == GraphicPurpose::Courtyard)
            || self.artwork.iter().any(|artwork| artwork.purpose == GraphicPurpose::Courtyard)
    }

    /// The library check's finding for a footprint that requires a courtyard, has pads and
    /// draws none. Footprints that do not require one are never reported.
    pub fn missing_courtyard(&self) -> Option<String> {
        (self.courtyard_required && !self.pads.is_empty() && !self.has_courtyard())
            .then(|| format!("footprint {} requires a courtyard but has none", self.id))
    }

    /// Whether any physical pad has a distinct opposite-face land or per-layer pad stack.
    pub fn has_padstacks(&self) -> bool {
        self.pads.iter().any(|pad| {
            #[cfg(test)]
            PADSTACK_SCAN_VISITS.set(PADSTACK_SCAN_VISITS.get() + 1);
            pad.opposite_copper.is_some() || pad.pad_stack.is_some()
        })
    }

    /// Keep historical hole, pad-stack and orientation requirements, and reject courtyard
    /// metadata in older formats. Versions 7, 8, 9 and 15 allow orientation; version 8 is used
    /// only when a pad has distinct opposite copper and version 9 only when a pad has a per-layer
    /// stack, while version 15 accepts all supported pad-stack and courtyard metadata. Pad and
    /// hole dimensions are validated separately.
    pub(crate) fn validate_format(&self) -> Result<(), String> {
        let format = self.format.as_str();
        if matches!(
            format,
            LEGACY_FORMAT | NPTH_FORMAT | SLOT_FORMAT | MIXED_HOLES_FORMAT | ORIENTATION_FORMAT | PADSTACK_FORMAT | LAYER_PADSTACK_FORMAT
        ) && self.has_height_content()
        {
            return Err(format!("footprint format must be {CURRENT_FORMAT} for a courtyard height band or requirement"));
        }
        let has_legacy_stack = self.pads.iter().any(|pad| pad.opposite_copper.is_some());
        let has_layer_stack = self.pads.iter().any(|pad| pad.pad_stack.is_some());
        if format != CURRENT_FORMAT && ((format == PADSTACK_FORMAT) != has_legacy_stack || (format == LAYER_PADSTACK_FORMAT) != has_layer_stack) {
            return Err("footprint format does not match its authored pad stack".into());
        }
        let matches_content = match format {
            ORIENTATION_FORMAT | PADSTACK_FORMAT | LAYER_PADSTACK_FORMAT | CURRENT_FORMAT => true,
            LEGACY_FORMAT | NPTH_FORMAT | SLOT_FORMAT | MIXED_HOLES_FORMAT if self.orientation.is_some() => {
                return Err(format!(
                    "footprint format must be {ORIENTATION_FORMAT}, {PADSTACK_FORMAT}, {LAYER_PADSTACK_FORMAT}, or {CURRENT_FORMAT} for a definition with an orientation statement"
                ));
            }
            MIXED_HOLES_FORMAT => true,
            LEGACY_FORMAT => self.non_plated_holes.is_empty() && !self.has_plated_slots(),
            NPTH_FORMAT => !self.non_plated_holes.is_empty() && !self.has_plated_slots(),
            SLOT_FORMAT => self.has_plated_slots(),
            _ => return Err(format!("unsupported footprint format {}", self.format)),
        };
        if !matches_content {
            return Err("footprint format does not match its authored hole content".into());
        }
        Ok(())
    }

    /// Validate the schema, provenance, bounded geometry and distinct electrical pad identifiers.
    /// Land-less circular NPTH never takes part in the electrical pad checks.
    pub(crate) fn validate(&self) -> Result<(), String> {
        self.validate_mode(false)
    }
    /// A draft can temporarily have no pads, mechanical holes or artwork.
    pub(crate) fn validate_draft(&self) -> Result<(), String> {
        self.validate_mode(true)
    }
    /// Check shared constraints before accepting either an editable draft or a published package.
    /// Exceeding the pad or artwork limit is refused with a message that names the limit and the count.
    /// A format that does not match the authored features and a `pin_1` naming no pad are
    /// also refused with their own reasons.
    fn validate_mode(&self, draft: bool) -> Result<(), String> {
        if self.pads.len() > MAX_PADS {
            return Err(format!("a footprint has at most {MAX_PADS} pads, not {}", self.pads.len()));
        }
        if self.artwork.len() > MAX_ARTWORK {
            return Err(format!("a footprint has at most {MAX_ARTWORK} artwork objects, not {}", self.artwork.len()));
        }
        self.validate_format()?;
        for artwork in &self.artwork {
            validate_courtyard_height(artwork.purpose, artwork.height_min_nm, artwork.height_max_nm)?;
        }
        for graphic in &self.graphics {
            validate_courtyard_height(graphic.purpose, graphic.height_min_nm, graphic.height_max_nm)?;
        }
        if self.non_plated_holes.len() > MAX_MECHANICAL_HOLES || self.non_plated_holes.iter().any(|hole| !hole.valid()) {
            return Err("invalid circular non-plated hole count, centre or finished diameter".into());
        }
        let numbers: BTreeSet<_> = self.pads.iter().map(|pad| pad.number.as_str()).collect();
        if self.orientation.as_ref().and_then(|o| o.pin_1.as_deref()).is_some_and(|pin| !numbers.contains(pin)) {
            return Err("orientation pin_1 names no pad of this footprint".into());
        }
        if !self.has_valid_identity()
            || !text(&self.name, 200)
            || !text(&self.license, 200)
            || !text(&self.source.kind, 64)
            || !text(&self.source.reference, 2048)
            || !text(&self.source.locator, 1024)
            || (!draft
                && self.pads.is_empty()
                && self.non_plated_holes.is_empty()
                && (!matches!(self.format.as_str(), ORIENTATION_FORMAT | CURRENT_FORMAT) || (self.artwork.is_empty() && self.silkscreen.is_empty())))
            || numbers.len() != self.pads.len()
            || self.pads.iter().any(|p| crate::schematic::PinNumber::new(&p.number).is_none())
            || self.artwork.iter().any(|a| a.graphic.fill != crate::library_graphics::Fill::None || a.graphic.validate(MAX_OFFSET_NM).is_err())
            || self.graphics.len() > 64
            || self.silkscreen.len() > 64
            || self.reference.as_deref().is_some_and(|font| !matches!(font, "pcbcraft-stroke-1" | "pcbcraft-technical-1"))
            || self
                .reference_offset
                .is_some_and(|offset| self.reference.is_none() || offset == super::DEFAULT_REFERENCE_OFFSET || !super::valid_reference_offset(offset))
            || self.silkscreen.iter().any(|path| {
                !(2..=64).contains(&path.points.len())
                    || (path.closed && path.points.len() < 3)
                    || path.points.iter().any(|p| !rectangle(*p, 1, 1, 0))
            })
            || self.pads.iter().any(|p| !p.valid())
            || self.graphics.iter().any(|g| !rectangle(g.center, g.width_nm, g.height_nm, g.rotation))
        {
            return Err("invalid footprint identity, metadata, pad identities or rectangle geometry".into());
        }
        Ok(())
    }
}

/// Parse and validate a project copy without consulting built-in sources or upgrading its revision.
pub(crate) fn read_saved(bytes: &[u8]) -> Result<Arc<FootprintDefinition>, String> {
    let definition: FootprintDefinition = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    definition.validate()?;
    Ok(Arc::new(definition))
}

/// Emit the shared native bytes for a validated footprint dependency, checking the
/// version/feature pair without rerunning geometric and electrical validation on save.
pub(crate) fn write_saved(definition: &FootprintDefinition) -> Result<Vec<u8>, String> {
    definition.validate_format()?;
    let mut bytes = serde_json::to_vec_pretty(definition).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Resolve an original built-in definition. A project pins this copy once, rather than resolving
/// its placement geometry from the installed catalog on every load.
pub(crate) fn basic_components(id: &str) -> Option<Arc<FootprintDefinition>> {
    static CATALOG: std::sync::LazyLock<Vec<Option<Arc<FootprintDefinition>>>> =
        std::sync::LazyLock::new(|| BASIC_COMPONENTS.iter().map(|text| read_saved(text.as_bytes()).ok()).collect());
    BASIC_COMPONENT_IDS.iter().position(|name| *name == id).and_then(|index| CATALOG[index].clone())
}

#[cfg(test)]
mod tests;
