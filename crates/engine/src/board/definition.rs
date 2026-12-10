//! Original native footprint definitions, pinned independently from symbol graphics and placements.
use crate::schematic::{Point, TextAlign};
use serde::{Deserialize, Serialize};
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
/// Historical format 6 plus an optional assembly orientation statement.
pub(crate) const ORIENTATION_FORMAT: &str = "pcbcraft-footprint/7";
/// Historical format for definitions with at least one distinct opposite-side copper land.
pub(crate) const PADSTACK_FORMAT: &str = "pcbcraft-footprint/8";
/// Historical format for per-layer copper lands and independent process apertures.
pub(crate) const LAYER_PADSTACK_FORMAT: &str = "pcbcraft-footprint/9";
/// Historical format for definitions with polygonal copper lands or process apertures.
pub(crate) const POLYGON_PAD_FORMAT: &str = "pcbcraft-footprint/10";
/// Footprint-local named user layers with shapes and literal stroke text.
pub(crate) const USER_ARTWORK_FORMAT: &str = "pcbcraft-footprint/14";
/// Historical format 14 plus separate (windowed) paste openings on a pad face, which it requires.
pub(crate) const WINDOWED_PASTE_FORMAT: &str = "pcbcraft-footprint/15";
/// The write format for every definition without filled artwork: all earlier footprint features
/// plus optional assembly label settings.
pub(crate) const CURRENT_FORMAT: &str = "pcbcraft-footprint/21";
/// Format 21 plus solid fill on closed silkscreen artwork, which it requires. It is written only
/// for a definition with such a fill, so every other definition keeps format 21 and its bytes.
pub(crate) const FILLED_SILK_FORMAT: &str = "pcbcraft-footprint/23";
/// Every native footprint format this build reads, oldest first.
pub(crate) const FORMATS: [&str; 12] = [
    LEGACY_FORMAT,
    NPTH_FORMAT,
    SLOT_FORMAT,
    MIXED_HOLES_FORMAT,
    ORIENTATION_FORMAT,
    PADSTACK_FORMAT,
    LAYER_PADSTACK_FORMAT,
    POLYGON_PAD_FORMAT,
    USER_ARTWORK_FORMAT,
    WINDOWED_PASTE_FORMAT,
    CURRENT_FORMAT,
    FILLED_SILK_FORMAT,
];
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
    include_str!("../../../../libraries/basic-components/footprints/sot23-r5.json"),
    include_str!("../../../../libraries/basic-components/footprints/header-1x02-254.json"),
    include_str!("../../../../libraries/basic-components/footprints/resistor-0805.json"),
    include_str!("../../../../libraries/basic-components/footprints/resistor-1206.json"),
    include_str!("../../../../libraries/basic-components/footprints/soic8.json"),
    include_str!("../../../../libraries/basic-components/footprints/sot563-r2.json"),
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
    #[serde(default, deserialize_with = "super::post_machining::read_operations", skip_serializing_if = "Vec::is_empty")]
    pub machining: Vec<super::post_machining::Operation>,
    /// Concentric land on the side opposite mounting, for a circular plated hole.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::padstack::present_land")]
    pub opposite_copper: Option<super::padstack::LandGeometry>,
    /// Optional per-layer copper and process aperture overrides.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub pad_stack: Option<Box<super::padstack::PadStack>>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub process: Option<super::pad_process::Process>,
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
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PadShape {
    Rectangle,
    RoundedRectangle,
    Circle,
    Oval,
    /// Simple land outline relative to the pad anchor. A convex outline may have a round stroke.
    Polygon {
        points: Arc<[Point]>,
        stroke_nm: i64,
    },
    Compound {
        geometry: Arc<super::compound_pad::CompoundPad>,
        #[serde(default, skip_serializing_if = "zero")]
        offset_nm: i64,
        /// Final height of the centered rectangle joined to an eroded stencil opening.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
        paste_anchor_height_nm: Option<i64>,
    },
    ChamferedRectangle {
        rounding_ppm: u32,
        chamfer_ppm: u32,
        chamfered: [bool; 4],
        #[serde(default, skip_serializing_if = "zero")]
        offset_nm: i64,
    },
    Trapezoid {
        delta_nm: [i64; 2],
        #[serde(default, skip_serializing_if = "zero")]
        offset_nm: i64,
    },
}

impl PadShape {
    /// Whether this shape requires the polygon pad format.
    pub fn is_polygon(&self) -> bool {
        matches!(self, Self::Polygon { .. })
    }

    /// Whether this outline retains fractional line or circular geometry.
    pub fn uses_analytic_material(&self) -> bool {
        matches!(self, Self::Compound { .. } | Self::ChamferedRectangle { .. } | Self::Trapezoid { .. })
    }

    pub(crate) fn transformed_rotation(&self, rotation: u16, transform: crate::library_graphics::Transform) -> u16 {
        if self.uses_analytic_material() {
            // Pad rotation is counterclockwise in the editor's downward-Y frame.
            (360 - transform.angle(-(rotation as i16))) % 360
        } else {
            transform.angle(rotation as i16)
        }
    }

    pub(super) fn analytic_offset_mut(&mut self) -> Option<&mut i64> {
        match self {
            Self::Compound { offset_nm, .. } | Self::ChamferedRectangle { offset_nm, .. } | Self::Trapezoid { offset_nm, .. } => Some(offset_nm),
            _ => None,
        }
    }

    pub(super) fn has_paste_anchor_addback(&self) -> bool {
        matches!(self, Self::Compound { paste_anchor_height_nm: Some(_), .. })
    }

    pub(crate) fn analytic_material(&self, size_nm: [i64; 2]) -> Result<pcbcraft_geometry::planar::Regions, String> {
        use pcbcraft_geometry::planar::Regions;
        let (material, offset) = match self {
            Self::Compound { geometry, offset_nm, .. } => (geometry.material(size_nm)?, *offset_nm),
            Self::ChamferedRectangle { rounding_ppm, chamfer_ppm, chamfered, offset_nm } => {
                (Regions::chamfered_rectangle(size_nm, *rounding_ppm, *chamfer_ppm, *chamfered).map_err(|error| error.to_string())?, *offset_nm)
            }
            Self::Trapezoid { delta_nm, offset_nm } => (Regions::trapezoid(size_nm, *delta_nm).map_err(|error| error.to_string())?, *offset_nm),
            _ => return Err("Analytic pad geometry required.".into()),
        };
        if !(-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&offset) {
            return Err("Pad offset exceeds native geometry limits.".into());
        }
        let material = if offset == 0 { material } else { material.offset_line_arc(offset).map_err(|error| error.to_string())? };
        if let Self::Compound { geometry, paste_anchor_height_nm: Some(height), .. } = self {
            let width = size_nm[0] + 2 * offset;
            if geometry.anchor != super::compound_pad::Anchor::Rectangle
                || offset >= 0
                || ![width, *height].into_iter().all(|axis| (1..=MAX_OFFSET_NM).contains(&axis))
                || *height <= size_nm[1] + 2 * offset
            {
                return Err("Invalid rectangular anchor addition to the eroded compound paste opening.".into());
            }
            let anchor = Regions::centered_rectangle([width, *height]).map_err(|e| e.to_string())?;
            return Regions::union_all(&[material, anchor]).map_err(|e| e.to_string());
        }
        Ok(material)
    }

    /// Transform polygon vertices while leaving parameterized shapes unchanged.
    pub fn map_polygon(&self, map: impl Fn(Point) -> Point) -> Self {
        match self {
            Self::Polygon { points, stroke_nm } => Self::Polygon { points: points.iter().copied().map(map).collect(), stroke_nm: *stroke_nm },
            _ => self.clone(),
        }
    }

    /// Reflect local polygon coordinates for an authored orientation change. The angle
    /// update already accounts for the transformed local X axis.
    pub(crate) fn reflected_local(&self, t: crate::library_graphics::Transform) -> Self {
        if t.mirror_x == t.mirror_y {
            return self.clone();
        }
        match self {
            Self::Compound { geometry, offset_nm, paste_anchor_height_nm } => Self::Compound {
                geometry: Arc::new(geometry.reflected_local_y()),
                offset_nm: *offset_nm,
                paste_anchor_height_nm: *paste_anchor_height_nm,
            },
            Self::ChamferedRectangle { rounding_ppm, chamfer_ppm, chamfered: [tl, tr, br, bl], offset_nm } => Self::ChamferedRectangle {
                rounding_ppm: *rounding_ppm,
                chamfer_ppm: *chamfer_ppm,
                chamfered: [*bl, *br, *tr, *tl],
                offset_nm: *offset_nm,
            },
            Self::Trapezoid { delta_nm: [dx, dy], offset_nm } => Self::Trapezoid { delta_nm: [*dx, dy.saturating_neg()], offset_nm: *offset_nm },
            _ => self.map_polygon(|p| Point { y_nm: -p.y_nm, ..p }),
        }
    }

    /// Recognize an unexpanded simple outline outside the historical convex pad format.
    pub fn needs_concave_format(&self) -> bool {
        matches!(self, Self::Polygon { points, .. } if !super::geometry::polygon::strictly_convex(points))
    }

    /// Validate bounded geometry before an authored pad reaches the board.
    pub fn valid_polygon(points: &[Point], stroke_nm: i64) -> bool {
        (3..=32).contains(&points.len())
            && (0..=MAX_OFFSET_NM).contains(&stroke_nm)
            && points.iter().all(|p| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&p.x_nm) && (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&p.y_nm))
            && (super::geometry::polygon::strictly_convex(points) || stroke_nm == 0 && super::geometry::polygon::simple(points))
    }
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
}

/// Refusal for fill on artwork other than a closed silkscreen shape.
pub const FILL_REFUSAL: &str = "Only closed silkscreen artwork can be filled";

impl Artwork {
    /// Whether this artwork asks for any fill. Only a closed silkscreen shape may be solid-filled,
    /// and only in [`FILLED_SILK_FORMAT`].
    pub fn filled(&self) -> bool {
        self.graphic.fill != crate::library_graphics::Fill::None
    }

    /// Whether this artwork's purpose and shape can carry a solid fill: a silkscreen rectangle,
    /// circle or closed polyline. Its outline must still triangulate (see [`Self::validate_fill`]).
    pub fn can_fill(&self) -> bool {
        use crate::library_graphics::Geometry;
        self.purpose == GraphicPurpose::Silkscreen
            && matches!(self.graphic.geometry, Geometry::Rectangle { .. } | Geometry::Circle { .. } | Geometry::Polyline { closed: true, .. })
    }

    /// Triangles filling one of this artwork's [`paths`](crate::library_graphics::Graphic::paths),
    /// as indices into `points`. A repeated closing point is ignored, so the indices also hold for
    /// the path with that point. Unfilled artwork, and an outline that does not triangulate (one
    /// that crosses itself or has no area), give no triangles.
    pub fn fill_triangles(&self, points: &[Point]) -> Vec<[u32; 3]> {
        if self.graphic.fill != crate::library_graphics::Fill::Solid {
            return Vec::new();
        }
        let distinct = match points {
            [first, .., last] if first == last => &points[..points.len() - 1],
            _ => points,
        };
        super::user_artwork::fill_triangles(distinct).unwrap_or_default()
    }

    /// Check a fill against what a footprint can hold. Unfilled artwork passes; its geometry is
    /// checked with the rest of the definition. A solid fill needs a closed silkscreen shape
    /// within the footprint bounds whose outline does not cross itself; its stroke may be zero.
    /// Other layers, open shapes and non-solid fills are refused with [`FILL_REFUSAL`] and the
    /// artwork's actual purpose and shape.
    pub(crate) fn validate_fill(&self) -> Result<(), String> {
        use crate::library_graphics::Fill;
        match self.graphic.fill {
            Fill::None => Ok(()),
            Fill::Background => Err(format!("{FILL_REFUSAL}, and only with solid fill")),
            Fill::Solid if !self.can_fill() => Err(format!("{FILL_REFUSAL}; this is {}", self.describe())),
            Fill::Solid => {
                self.graphic.validate_geometry(MAX_OFFSET_NM, 0)?;
                if self.graphic.paths().iter().any(|path| self.fill_triangles(path).is_empty()) {
                    return Err("Filled silkscreen artwork needs an outline that does not cross itself".into());
                }
                Ok(())
            }
        }
    }

    /// Name the purpose and shape for a fill refusal, such as "an open silkscreen polyline".
    fn describe(&self) -> String {
        use crate::library_graphics::Geometry;
        let purpose = match self.purpose {
            GraphicPurpose::Fabrication => "fabrication",
            GraphicPurpose::Silkscreen => "silkscreen",
            GraphicPurpose::Courtyard => "courtyard",
        };
        match &self.graphic.geometry {
            Geometry::Line { .. } => format!("a {purpose} line"),
            Geometry::Rectangle { .. } => format!("a {purpose} rectangle"),
            Geometry::Circle { .. } => format!("a {purpose} circle"),
            Geometry::Arc { .. } => format!("an open {purpose} arc"),
            Geometry::Polyline { closed: true, .. } => format!("a closed {purpose} polyline"),
            Geometry::Polyline { closed: false, .. } => format!("an open {purpose} polyline"),
            Geometry::Text { .. } => format!("{purpose} text"),
        }
    }
}

/// The oldest write format that holds a definition with this artwork: [`FILLED_SILK_FORMAT`]
/// when any of it is filled, otherwise [`CURRENT_FORMAT`], so a definition without a fill keeps
/// writing format 21 byte for byte.
pub(crate) fn write_format(artwork: &[Artwork]) -> &'static str {
    if artwork.iter().any(Artwork::filled) { FILLED_SILK_FORMAT } else { CURRENT_FORMAT }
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

impl Source {
    /// UTF-8 byte limits of `kind`, `reference` and `locator`, shared by footprints and symbols.
    pub const LIMITS: [(&'static str, usize); 3] = [("kind", 64), ("reference", 2048), ("locator", 1024)];

    /// The three strings in [`Self::LIMITS`] order.
    fn fields(&self) -> [&str; 3] {
        [self.kind.as_str(), self.reference.as_str(), self.locator.as_str()]
    }

    /// Whether every string is nonempty, trimmed, free of control characters and within its
    /// UTF-8 byte limit. The locator is descriptive; nothing is fetched.
    pub(crate) fn valid(&self) -> bool {
        self.fields().into_iter().zip(Self::LIMITS).all(|(value, (_, max))| text(value, max))
    }

    /// [`Self::valid`] with an error naming the first field that breaks the rules.
    ///
    /// # Errors
    /// The first of `kind`, `reference` or `locator` that is empty, untrimmed, contains a
    /// control character or exceeds its byte limit.
    pub(crate) fn validate(&self) -> Result<(), String> {
        for (value, (field, max)) in self.fields().into_iter().zip(Self::LIMITS) {
            if !text(value, max) {
                return Err(format!("source {field} must be 1 to {max} UTF-8 bytes, trimmed and on one line"));
            }
        }
        Ok(())
    }
}

/// A circular, non-plated through hole in local footprint coordinates. It has no
/// copper land, pad number or terminal. Its diameter is the finished opening.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CircularNpth {
    pub center: Point,
    pub diameter_nm: i64,
    #[serde(default, deserialize_with = "super::post_machining::read_operations", skip_serializing_if = "Vec::is_empty")]
    pub machining: Vec<super::post_machining::Operation>,
}

impl CircularNpth {
    /// Bound the centre and finished diameter to the same envelope as existing footprint geometry.
    fn valid(&self) -> bool {
        rectangle(self.center, self.diameter_nm, self.diameter_nm, 0)
    }
}

/// Optional defaults for the assembly label. The label's text is always the component's reference
/// designator; omitted settings resolve to the footprint body centre, no rotation and the default size.
/// It decodes only from an object, as does each of its records, never from a positional array.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AssemblyLabel {
    /// Local position of the centre of the lettering.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Point>,
    /// Counterclockwise whole degrees, 0 through 359.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<super::reference::Size>,
}

/// The fields of an assembly label record, with the position and size records object-only.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssemblyLabelRecord {
    #[serde(default, deserialize_with = "present_object")]
    position: Option<Point>,
    #[serde(default, deserialize_with = "super::reference::present")]
    rotation: Option<u16>,
    #[serde(default, deserialize_with = "present_object")]
    size: Option<super::reference::Size>,
}

impl<'de> Deserialize<'de> for AssemblyLabel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let AssemblyLabelRecord { position, rotation, size } = object(deserializer)?;
        Ok(Self { position, rotation, size })
    }
}

/// Decode a record only from an object: a derived decoder also reads a positional sequence.
fn object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<T, D::Error> {
    struct Record<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Record<T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    deserializer.deserialize_map(Record(std::marker::PhantomData))
}

/// A present optional record, which must be an object; `null` is refused as for other settings.
fn present_object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    object(deserializer).map(Some)
}

/// Assembly label settings with every default applied, in footprint-local coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedAssemblyLabel {
    pub position: Point,
    pub rotation: u16,
    pub size: super::reference::Size,
}

impl AssemblyLabel {
    /// The default size matches the default silkscreen reference.
    pub const DEFAULT_SIZE: super::reference::Size = super::reference::Size { height_nm: 1_000_000, stroke_width_nm: 150_000 };

    /// Refuse an empty record, which is written by omitting the field, and out-of-range settings.
    pub fn validate(&self) -> Result<(), String> {
        if self == &Self::default() {
            return Err("Omit empty assembly label settings to use the defaults.".into());
        }
        if self.position.is_some_and(|position| !super::valid_reference_offset(position)) {
            return Err("Assembly label position must stay within the reference offset limit.".into());
        }
        if self.rotation.is_some_and(|rotation| rotation >= 360) {
            return Err("Assembly label rotation must be from 0 through 359 degrees.".into());
        }
        if self.size.is_some_and(|size| !(1..=10_000_000).contains(&size.height_nm) || !(1..=size.height_nm / 2).contains(&size.stroke_width_nm)) {
            return Err("Assembly label height must be positive and at most 10 mm, with stroke width at most half the height.".into());
        }
        Ok(())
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mechanical_slots: Vec<super::slot::MechanicalSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_layers: Vec<super::user_artwork::Layer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_artwork: Vec<super::user_artwork::Artwork>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<super::user_artwork::Field>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub process: Option<super::pad_process::Process>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net_ties: Vec<super::pad_groups::Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jumper_groups: Vec<super::pad_groups::Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_areas: Vec<super::footprint_rule_area::RuleArea>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<crate::board::footprint_assets::Asset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_body_models: Vec<crate::board::footprint_assets::BodyModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_images: Vec<crate::board::footprint_assets::ReferenceImage>,
    /// Closed through-cutouts in footprint coordinates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline_cutouts: Vec<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline_segments: Vec<Vec<Point>>,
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
    /// Optional assembly label defaults; only formats 21 and 23 carry them.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "super::reference::present")]
    pub assembly_label: Option<AssemblyLabel>,
    /// Optional assembly orientation statement. Formats 7 through 10, 14, 15, 21 and 23 can carry it; earlier
    /// formats read without one keep their format and bytes.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "orientation_object")]
    pub orientation: Option<Orientation>,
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
    /// Construct a numbered surface pad from footprint-local vertices. The centered anchor
    /// does not change the drawn copper. Convexity and bounds are checked before insertion.
    pub fn polygon(number: String, vertices: &[Point]) -> Result<Self, String> {
        if !PadShape::valid_polygon(vertices, 0) {
            return Err("Draw a simple pad outline with 3 to 32 distinct vertices.".into());
        }
        let extent = |axis: fn(&Point) -> i64| {
            let min = vertices.iter().map(axis).min().unwrap_or_default();
            let max = vertices.iter().map(axis).max().unwrap_or_default();
            let center = (min + max) / 2;
            (center, 2 * (max - center).max(center - min))
        };
        let (x_nm, width_nm) = extent(|p| p.x_nm);
        let (y_nm, height_nm) = extent(|p| p.y_nm);
        let center = Point { x_nm, y_nm };
        let points = vertices.iter().map(|p| Point { x_nm: p.x_nm - x_nm, y_nm: p.y_nm - y_nm }).collect();
        let pad = Self {
            number,
            center,
            width_nm,
            height_nm,
            rotation: 0,
            shape: PadShape::Polygon { points, stroke_nm: 0 },
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
        };
        if pad.valid() { Ok(pad) } else { Err("The polygon exceeds footprint pad bounds.".into()) }
    }

    /// Refresh the rectangular UI envelope after editing polygon coordinates or its stroke.
    pub fn update_polygon_envelope(&mut self) {
        if let PadShape::Polygon { points, stroke_nm } = &self.shape {
            let span = |axis: fn(&Point) -> i64| {
                points.iter().map(|point| axis(point).saturating_abs()).max().unwrap_or_default().saturating_mul(2).saturating_add(*stroke_nm)
            };
            self.width_nm = span(|point| point.x_nm);
            self.height_nm = span(|point| point.y_nm);
        }
    }

    /// Check the default land and all explicit layers for polygon geometry.
    pub(crate) fn has_polygon(&self) -> bool {
        self.shape.is_polygon()
            || self.opposite_copper.as_ref().is_some_and(|land| land.shape.is_polygon())
            || self.pad_stack.as_ref().is_some_and(|stack| stack.has_polygon())
    }

    /// Detect extended polygons in the default land or a layer-specific override.
    pub(crate) fn has_concave_polygon(&self) -> bool {
        self.shape.needs_concave_format()
            || self.opposite_copper.as_ref().is_some_and(|land| land.shape.needs_concave_format())
            || self.pad_stack.as_ref().is_some_and(|stack| stack.has_concave_polygon())
    }

    /// Whether a face carries separate paste openings, which need footprint format 15 or 21.
    pub(crate) fn has_paste_openings(&self) -> bool {
        self.pad_stack.as_ref().is_some_and(|stack| stack.has_paste_openings())
    }

    pub(crate) fn has_analytic_lands(&self) -> bool {
        self.shape.uses_analytic_material()
            || self.opposite_copper.as_ref().is_some_and(|land| land.shape.uses_analytic_material())
            || self.pad_stack.as_ref().is_some_and(|stack| stack.has_analytic_lands())
    }

    /// Get the reusable shape shared by simple pads and individual padstack lands.
    pub fn land(&self) -> super::padstack::LandGeometry {
        super::padstack::LandGeometry {
            width_nm: self.width_nm,
            height_nm: self.height_nm,
            rotation: self.rotation,
            shape: self.shape.clone(),
            corner_radius_nm: self.corner_radius_nm,
        }
    }

    /// Resolve the authored local land on the mounting face, including deliberate omissions.
    pub fn mounting_land(&self) -> Option<super::padstack::OffsetLand> {
        use super::padstack::{CopperSelector, LayerFeature, OffsetLand};
        match self.pad_stack.as_ref().and_then(|stack| stack.copper.iter().find(|entry| entry.layer == CopperSelector::Mounting)) {
            Some(entry) => match &entry.feature {
                LayerFeature::Shape { land } => Some(land.clone()),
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

    /// Require an enclosed anchor for SMD polygons and exactly one enclosed opening on plated pads.
    pub(crate) fn valid(&self) -> bool {
        let land = self.land();
        if !land.continuous_copper()
            || self.shape.has_paste_anchor_addback()
            || self.opposite_copper.as_ref().is_some_and(|land| land.shape.has_paste_anchor_addback())
            || self.process.is_some_and(|process| !process.valid())
            || !super::post_machining::valid(&self.machining, self.drill_nm)
        {
            return false;
        }
        if let Some(stack) = &self.pad_stack
            && (self.opposite_copper.is_some()
                || !stack.valid(self.center, self.copper, self.drill_nm, self.plated_slot.is_some())
                || stack.validate_paste_openings(self).is_err())
        {
            return false;
        }
        match (self.copper, self.drill_nm, self.plated_slot, self.opposite_copper.clone()) {
            (CopperBinding::ComponentSide, None, None, None) => {
                land.valid(self.center)
                    && match &self.shape {
                        PadShape::Polygon { points, stroke_nm } => {
                            super::geometry::Contour::polygon(points.clone(), *stroke_nm).boundary_margin_nm(Point { x_nm: 0, y_nm: 0 }) >= 0.
                        }
                        shape if shape.uses_analytic_material() => {
                            land.place(self.center, &|point| point).contour().boundary_margin_nm(self.center) >= 0.
                        }
                        _ => true,
                    }
            }
            // Keep the authored-dimension check for uniform pads saved by older versions.
            (CopperBinding::AllCopper, Some(diameter), None, None) => {
                land.valid(self.center)
                    && diameter > 0
                    && diameter < self.width_nm.min(self.height_nm)
                    && (!(self.shape.is_polygon() || self.shape.uses_analytic_material())
                        || land.place(self.center, &|p| p).contour().boundary_margin_nm(self.center) > diameter as f64 / 2.)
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
        if self.shape.needs_concave_format() || self.shape.uses_analytic_material() {
            return false;
        }
        let land = self.land().place(self.center, &|p| p).contour();
        slot.resolve(self.center, 0, false).is_some_and(|hole| hole.annular_ring_nm(&land) > 0.)
    }

    /// Resolve the land's bounding corners in footprint coordinates. Use on validated pads.
    pub fn local_corners(&self) -> [Point; 4] {
        self.land().local_corners(self.center)
    }
}

impl FootprintDefinition {
    /// Resolve complete generated reference strokes in local coordinates for editing and fabrication.
    /// Apply both the library default and the placement displacement.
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
        self.reference_layout(text, style, offset, appearance, pads).0
    }

    /// Resolve the complete library preview and flag potential clearance concerns against
    /// conservative unplaced pad bounds. Board DRC uses the actual installed mask openings.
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

    /// Find the placement offset that aligns the printed ink with a footprint-local source anchor.
    /// The text axes define justification even when the imported text is rotated.
    pub(crate) fn reference_offset_for_ink(
        &self,
        reference: &str,
        style: super::silkscreen::Settings,
        appearance: &super::reference::Text,
        at: Point,
        vertical: super::drawing::VerticalAlign,
    ) -> Option<Point> {
        let resolved = super::reference::Resolved::new(Some(self), reference, style, Some(appearance));
        let mut visible = appearance.clone();
        visible.visible = Some(true);
        let (paths, _) = self.reference_layout(reference, style, super::DEFAULT_REFERENCE_OFFSET, Some(&visible), self.pads.iter());
        let inverse = (360 - resolved.rotation) % 360;
        let mut points = paths.into_iter().flatten().map(|point| super::rotate(point.x_nm, point.y_nm, inverse));
        let first = points.next()?;
        let (left, top, right, bottom) =
            points.fold((first.0, first.1, first.0, first.1), |(l, t, r, b), (x, y)| (l.min(x), t.min(y), r.max(x), b.max(y)));
        let stroke = resolved.size.stroke_width_nm;
        let x = match resolved.align {
            crate::schematic::TextAlign::Start => left - stroke / 2,
            crate::schematic::TextAlign::End => right + (stroke + 1) / 2,
            crate::schematic::TextAlign::Middle => (left + right) / 2,
        };
        let y = match vertical {
            super::drawing::VerticalAlign::Top => top - stroke / 2,
            super::drawing::VerticalAlign::Bottom => bottom + (stroke + 1) / 2,
            super::drawing::VerticalAlign::Middle => (top + bottom) / 2,
        };
        let (x, y) = super::rotate(x, y, resolved.rotation);
        let offset = Point { x_nm: at.x_nm - x, y_nm: at.y_nm - y };
        super::valid_reference_offset(offset).then_some(offset)
    }

    /// The centre of the footprint body: the bounding box of its fabrication graphics and artwork,
    /// including shapes on either fabrication layer, or of its pads, holes and non-plated slots
    /// when it has none, or the origin of an empty draft. Pads are bounded
    /// by the copper contour they have on the mounting face (a mounting-face override when they
    /// have one, the base land otherwise, nothing when that copper is omitted), so rounded ends
    /// and corners of rotated pads are taken into account.
    /// The result is clamped to the definition offset limit so defaults stay valid explicit values.
    pub fn body_centre(&self) -> Point {
        let corners = |center: Point, width: i64, height: i64, rotation: u16| {
            let (sin, cos) = f64::from(rotation).to_radians().sin_cos();
            [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(rx, ry)| {
                let (x, y) = (rx * width as f64, ry * height as f64);
                Point { x_nm: center.x_nm + (x * cos + y * sin).round() as i64, y_nm: center.y_nm + (y * cos - x * sin).round() as i64 }
            })
        };
        let body: Vec<Point> = self
            .graphics
            .iter()
            .filter(|graphic| graphic.purpose == GraphicPurpose::Fabrication)
            .flat_map(|graphic| corners(graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation))
            .chain(
                self.artwork
                    .iter()
                    .filter(|artwork| artwork.purpose == GraphicPurpose::Fabrication)
                    .flat_map(|artwork| artwork.graphic.paths().into_iter().flatten()),
            )
            .chain(
                self.layer_artwork
                    .iter()
                    .filter_map(|artwork| match artwork {
                        super::user_artwork::Artwork::Shape {
                            layer: super::user_artwork::LayerRef::Technical { purpose: super::user_artwork::TechnicalPurpose::Fabrication, .. },
                            shape,
                        } => Some(shape),
                        _ => None,
                    })
                    .flat_map(|shape| shape.paths().into_iter().flatten()),
            )
            .collect();
        let body = if body.is_empty() {
            self.pads
                .iter()
                .filter_map(|pad| pad.mounting_land()?.place(pad.center, &|point| point))
                .flat_map(|land| {
                    let [left, top, right, bottom] = land.contour().bounds().map(|bound| bound.round() as i64);
                    [Point { x_nm: left, y_nm: top }, Point { x_nm: right, y_nm: bottom }]
                })
                .chain(self.non_plated_holes.iter().flat_map(|hole| corners(hole.center, hole.diameter_nm, hole.diameter_nm, 0)))
                .chain(self.mechanical_slots.iter().filter_map(|slot| slot.resolve(slot.center, 0, false)).flat_map(|slot| {
                    let radius = (slot.width_nm() + 1) / 2;
                    slot.cap_centres().into_iter().flat_map(move |p| {
                        [Point { x_nm: p.x_nm - radius, y_nm: p.y_nm - radius }, Point { x_nm: p.x_nm + radius, y_nm: p.y_nm + radius }]
                    })
                }))
                .collect()
        } else {
            body
        };
        let (Some(left), Some(right)) = (body.iter().map(|p| p.x_nm).min(), body.iter().map(|p| p.x_nm).max()) else {
            return Point { x_nm: 0, y_nm: 0 };
        };
        let (Some(top), Some(bottom)) = (body.iter().map(|p| p.y_nm).min(), body.iter().map(|p| p.y_nm).max()) else {
            return Point { x_nm: 0, y_nm: 0 };
        };
        Point {
            x_nm: (left + (right - left) / 2).clamp(-MAX_OFFSET_NM, MAX_OFFSET_NM),
            y_nm: (top + (bottom - top) / 2).clamp(-MAX_OFFSET_NM, MAX_OFFSET_NM),
        }
    }

    /// Apply the defaults to the stored assembly label settings.
    pub fn assembly_label(&self) -> ResolvedAssemblyLabel {
        let label = self.assembly_label.unwrap_or_default();
        ResolvedAssemblyLabel {
            position: label.position.unwrap_or_else(|| self.body_centre()),
            rotation: label.rotation.unwrap_or(0),
            size: label.size.unwrap_or(AssemblyLabel::DEFAULT_SIZE),
        }
    }

    /// Resolve the assembly label strokes for a reference designator in local coordinates: the
    /// lettering is centred on the label position, then rotated about it. It uses the definition's
    /// reference font and is not clipped by pads.
    pub fn assembly_label_paths(&self, text: &str) -> Vec<Vec<Point>> {
        let label = self.assembly_label();
        if text.is_empty() || self.assembly_label.is_some_and(|label| label.validate().is_err()) {
            return Vec::new();
        }
        let style =
            super::silkscreen::Settings { text_height_nm: label.size.height_nm, stroke_width_nm: label.size.stroke_width_nm, pad_clearance_nm: 0 };
        let lettering =
            if self.reference.as_deref() == Some("pcbcraft-stroke-1") { super::silkscreen::legacy_lettering } else { super::silkscreen::lettering };
        let mut paths = lettering(text, 0, style);
        let points = || paths.iter().flatten();
        let (Some(left), Some(right)) = (points().map(|p| p.x_nm).min(), points().map(|p| p.x_nm).max()) else { return Vec::new() };
        let (Some(top), Some(bottom)) = (points().map(|p| p.y_nm).min(), points().map(|p| p.y_nm).max()) else { return Vec::new() };
        let (cx, cy) = (left + (right - left) / 2, top + (bottom - top) / 2);
        // Quarter turns stay exact; 90 degrees maps local (x, y) to (y, -x).
        let (sin, cos) = match label.rotation {
            0 => (0.0, 1.0),
            90 => (1.0, 0.0),
            180 => (0.0, -1.0),
            270 => (-1.0, 0.0),
            degrees => f64::from(degrees).to_radians().sin_cos(),
        };
        for point in paths.iter_mut().flatten() {
            let (x, y) = ((point.x_nm - cx) as f64, (point.y_nm - cy) as f64);
            point.x_nm = label.position.x_nm + (x * cos + y * sin).round() as i64;
            point.y_nm = label.position.y_nm + (y * cos - x * sin).round() as i64;
        }
        paths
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

    /// Whether any physical pad has a distinct opposite-face land or per-layer pad stack.
    pub fn has_padstacks(&self) -> bool {
        self.pads.iter().any(|pad| {
            #[cfg(test)]
            PADSTACK_SCAN_VISITS.set(PADSTACK_SCAN_VISITS.get() + 1);
            pad.opposite_copper.is_some() || pad.pad_stack.is_some()
        })
    }

    /// Keep historical feature requirements while allowing any supported mix in formats 6 and
    /// later. Formats 7 through 10, 14, 15, 21 and 23 allow orientation; format 8 requires legacy opposite
    /// copper; format 9 requires a per-layer pad stack; format 10 requires convex polygon geometry;
    /// format 14 accepts the extended records and either land representation; format 15 is
    /// format 14 that requires separate paste openings on a pad face. Format 21 is the write
    /// format: format 15 content, with paste openings optional and per-layer pad stacks in
    /// place of legacy opposite copper, plus optional assembly label settings. Format 23 is
    /// format 21 that requires filled artwork, and only format 23 may hold it.
    pub(crate) fn validate_format(&self) -> Result<(), String> {
        if !FORMATS.contains(&self.format.as_str()) {
            return Err(format!("unsupported footprint format {}", self.format));
        }
        let has_fill = self.artwork.iter().any(Artwork::filled);
        if has_fill != (self.format == FILLED_SILK_FORMAT) {
            return Err(if has_fill {
                format!("filled silkscreen artwork requires footprint format {FILLED_SILK_FORMAT}")
            } else {
                format!("footprint format {FILLED_SILK_FORMAT} requires filled silkscreen artwork; write {CURRENT_FORMAT} without it")
            });
        }
        let current = matches!(self.format.as_str(), CURRENT_FORMAT | FILLED_SILK_FORMAT);
        if self.assembly_label.is_some() && !current {
            return Err("assembly label settings require footprint format 21".into());
        }
        let has_format_14_content = !self.user_layers.is_empty()
            || !self.layer_artwork.is_empty()
            || !self.fields.is_empty()
            || self.process.is_some()
            || !self.net_ties.is_empty()
            || !self.jumper_groups.is_empty()
            || !self.rule_areas.is_empty()
            || !self.assets.is_empty()
            || !self.imported_body_models.is_empty()
            || !self.reference_images.is_empty()
            || self
                .pads
                .iter()
                .any(|pad| pad.process.is_some() || pad.has_concave_polygon() || pad.has_analytic_lands() || !pad.machining.is_empty())
            || self.non_plated_holes.iter().any(|hole| !hole.machining.is_empty())
            || !self.outline_cutouts.is_empty()
            || !self.outline_segments.is_empty()
            || !self.mechanical_slots.is_empty();
        let has_paste_openings = self.pads.iter().any(RectPad::has_paste_openings);
        if (self.format == WINDOWED_PASTE_FORMAT && !has_paste_openings) || (has_paste_openings && self.format != WINDOWED_PASTE_FORMAT && !current) {
            return Err(format!(
                "separate paste openings require {WINDOWED_PASTE_FORMAT} or {CURRENT_FORMAT}, and {WINDOWED_PASTE_FORMAT} requires a pad with separate paste openings"
            ));
        }
        if matches!(self.format.as_str(), USER_ARTWORK_FORMAT | WINDOWED_PASTE_FORMAT) {
            return Ok(());
        }
        if has_format_14_content && !current {
            return Err(format!(
                "extended footprint artwork, concave pads, outline paths, slots, machining and process rules require {USER_ARTWORK_FORMAT} or {CURRENT_FORMAT}"
            ));
        }
        let has_polygon = self.pads.iter().any(RectPad::has_polygon);
        if self.format == POLYGON_PAD_FORMAT {
            // Historical polygon definitions also permit either representation of the other lands.
            return if has_polygon { Ok(()) } else { Err("footprint format does not match its polygon pad geometry".into()) };
        }
        if has_polygon && !current {
            return Err("footprint format does not match its polygon pad geometry".into());
        }
        let has_legacy_stack = self.pads.iter().any(|pad| pad.opposite_copper.is_some());
        let has_layer_stack = self.pads.iter().any(|pad| pad.pad_stack.is_some());
        if (self.format == PADSTACK_FORMAT) != has_legacy_stack
            || (has_layer_stack && self.format != LAYER_PADSTACK_FORMAT && !current)
            || (self.format == LAYER_PADSTACK_FORMAT && !has_layer_stack)
        {
            return Err("footprint format does not match its authored pad stack".into());
        }
        let matches_content = match self.format.as_str() {
            LEGACY_FORMAT | NPTH_FORMAT | SLOT_FORMAT | MIXED_HOLES_FORMAT if self.orientation.is_some() => {
                return Err(format!("footprint format must be {ORIENTATION_FORMAT} or later for a definition with an orientation statement"));
            }
            MIXED_HOLES_FORMAT | ORIENTATION_FORMAT | PADSTACK_FORMAT | LAYER_PADSTACK_FORMAT | CURRENT_FORMAT | FILLED_SILK_FORMAT => true,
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
    /// Fill on anything but a closed silkscreen shape, a format that does not match the authored
    /// features and a `pin_1` naming no pad are also refused with their own reasons.
    fn validate_mode(&self, draft: bool) -> Result<(), String> {
        if self.pads.len() > MAX_PADS {
            return Err(format!("a footprint has at most {MAX_PADS} pads, not {}", self.pads.len()));
        }
        if self.artwork.len() > MAX_ARTWORK {
            return Err(format!("a footprint has at most {MAX_ARTWORK} artwork objects, not {}", self.artwork.len()));
        }
        // An unsupported fill names its own reason before the format that would hold it.
        for artwork in &self.artwork {
            artwork.validate_fill()?;
        }
        self.validate_format()?;
        if self.process.is_some_and(|process| !process.valid()) {
            return Err("invalid footprint or pad process override".into());
        }
        super::user_artwork::validate(&self.user_layers, &self.layer_artwork, &self.fields)?;
        super::pad_groups::validate(&self.pads, &self.net_ties, &self.jumper_groups)?;
        super::pad_groups::validate_copper_owners(self)?;
        super::footprint_rule_area::validate(&self.rule_areas)?;
        super::footprint_assets::validate(&self.assets, &self.imported_body_models, &self.reference_images)?;
        super::cutouts::validate(&self.outline_cutouts, &self.outline_segments)?;
        if let Some(label) = &self.assembly_label {
            label.validate()?;
        }
        if self.non_plated_holes.len() > MAX_MECHANICAL_HOLES || self.non_plated_holes.iter().any(|hole| !hole.valid()) {
            return Err("invalid circular non-plated hole count, centre or finished diameter".into());
        }
        if self.non_plated_holes.iter().any(|hole| !super::post_machining::valid(&hole.machining, Some(hole.diameter_nm))) {
            return Err("invalid secondary machining for a circular non-plated hole".into());
        }
        if self.mechanical_slots.len() > MAX_MECHANICAL_HOLES || self.mechanical_slots.iter().any(|slot| !slot.valid()) {
            return Err("invalid non-plated slot count, centre or finished dimensions".into());
        }
        for pad in &self.pads {
            if let Some(stack) = &pad.pad_stack {
                stack.validate_paste_openings(pad).map_err(|why| format!("pad {} paste openings: {why}", pad.number))?;
            }
        }
        let numbers: BTreeSet<_> = self.pads.iter().map(|pad| pad.number.as_str()).collect();
        if self.orientation.as_ref().and_then(|o| o.pin_1.as_deref()).is_some_and(|pin| !numbers.contains(pin)) {
            return Err("orientation pin_1 names no pad of this footprint".into());
        }
        if !self.has_valid_identity()
            || !text(&self.name, 200)
            || !text(&self.license, 200)
            || !self.source.valid()
            || (!draft
                && self.pads.is_empty()
                && self.non_plated_holes.is_empty()
                && self.mechanical_slots.is_empty()
                && self.outline_cutouts.is_empty()
                && self.outline_segments.is_empty()
                && self.rule_areas.is_empty()
                && self.reference_images.is_empty()
                && (self.layer_artwork.is_empty()
                    && !self.fields.iter().any(|field| field.visible && field.layer.is_some())
                    && (!matches!(
                        self.format.as_str(),
                        ORIENTATION_FORMAT | USER_ARTWORK_FORMAT | WINDOWED_PASTE_FORMAT | CURRENT_FORMAT | FILLED_SILK_FORMAT
                    ) || (self.artwork.is_empty() && self.silkscreen.is_empty()))))
            || numbers.len() != self.pads.len()
            || self.pads.iter().any(|p| crate::schematic::PinNumber::new(&p.number).is_none())
            || self.artwork.iter().any(|a| !a.filled() && a.graphic.validate(MAX_OFFSET_NM).is_err())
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
        let defaults = self.process.unwrap_or_default();
        for pad in &self.pads {
            pad.process
                .unwrap_or_default()
                .inherit(defaults)
                .validate_apertures(pad)
                .map_err(|why| format!("pad {} process opening: {why}", pad.number))?;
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
