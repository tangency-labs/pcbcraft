//! One shared description of a pad's hole and its copper, mask and paste per layer purpose.
//!
//! A [`PadStack`] holds at most one [`Hole`] and the lands of every copper layer purpose. A
//! footprint pad is a numbered stack; a free mechanical hole is an unnumbered stack with a
//! non-plated hole and no lands. Lengths are integer nanometres, angles integer millidegrees
//! and ratios parts per million.
//!
//! Older footprint pads and circular non-plated holes read as stacks through
//! [`super::definition::FootprintDefinition::pad_stacks`], so every consumer can read a single
//! record whatever format the definition was saved in.
//!
//! Hole sizes are finished sizes. The optional [`Hole::drilled`] and [`Hole::tool`] sizes are
//! informational extras that never replace them; their consistency is reported by
//! [`Hole::findings`] rather than refused when a definition is read, so a library holding an
//! inconsistent value still opens and keeps its bytes.
use super::definition::{MAX_OFFSET_NM, valid_id};
use crate::schematic::Point;
use serde::{Deserialize, Deserializer, Serialize};

const FULL_TURN_MDEG: u32 = 360_000;
const HALF_TURN_MDEG: u32 = FULL_TURN_MDEG / 2;
/// A ratio of one half of the short land side, in parts per million.
const HALF_RATIO_PPM: u32 = 500_000;
/// Most vertices of a custom polygon land or opening.
pub const MAX_POLYGON_VERTICES: usize = 256;
/// Most explicit mask or paste shapes on one side of a stack.
pub const MAX_OPENING_SHAPES: usize = 64;
/// Highest inner copper layer index; a stack has at most 64 copper layers, two of them outer.
pub const MAX_INNER_INDEX: u8 = 62;
/// Most spokes of one thermal relief.
pub const MAX_SPOKES: u8 = 8;

/// Stable names of the hole findings shared by editors, the library checker, tests and messages.
pub mod finding {
    /// A `drilled` or `tool` size is zero or negative.
    pub const EXTRA_SIZE_NOT_POSITIVE: &str = "hole.extra_size_not_positive";
    /// A `drilled.tolerance` value is negative.
    pub const TOLERANCE_NEGATIVE: &str = "hole.tolerance_negative";
    /// `drilled` on an obround or rectangular hole has no length.
    pub const DRILLED_LENGTH_MISSING: &str = "hole.drilled_length_missing";
    /// A circular hole has a drilled length.
    pub const DRILLED_LENGTH_NOT_ALLOWED: &str = "hole.drilled_length_not_allowed";
    /// An obround hole's drilled length is below its drilled width.
    pub const DRILLED_LENGTH_BELOW_WIDTH: &str = "hole.drilled_length_below_width";
    /// A plated hole is drilled smaller than its finished size.
    pub const DRILLED_BELOW_FINISHED: &str = "hole.drilled_below_finished";
    /// A non-plated hole states a drilled size different from its finished size.
    pub const DRILLED_NOT_EQUAL_FINISHED: &str = "hole.drilled_not_equal_finished";
    /// Warning only: a slot's requested tool is wider than the cut it makes.
    pub const SLOT_TOOL_WIDER_THAN_CUT: &str = "hole.slot_tool_wider_than_cut";
}

/// Outline of a finished hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoleShape {
    Circle,
    Obround,
    Rect,
}

/// How a hole is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoleMethod {
    #[default]
    Mechanical,
    Laser,
    Punched,
    Plasma,
}

/// Whether the hole wall is plated. A non-plated hole never joins a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Plating {
    Plated,
    NonPlated,
}

/// Copper layers a hole passes through. Footprint holes always pass through the board;
/// blind and buried spans belong to board vias, which name their layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Span {
    #[default]
    Through,
}

/// Board side, seen from the footprint's component side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    ComponentSide,
    OppositeSide,
}

/// A permitted deviation of a finished size: up to `plus_nm` larger and `minus_nm` smaller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tolerance {
    pub plus_nm: i64,
    pub minus_nm: i64,
}

impl Tolerance {
    /// Both magnitudes are non-negative and leave a positive size below `size_nm`.
    fn valid_for(self, size_nm: i64) -> bool {
        (0..=MAX_OFFSET_NM).contains(&self.plus_nm) && (0..size_nm).contains(&self.minus_nm)
    }
}

/// A flat-bottomed widening of the hole from one side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Counterbore {
    pub side: Side,
    pub diameter_nm: i64,
    pub depth_nm: i64,
}

/// A conical widening of the hole from one side, with its included angle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Countersink {
    pub side: Side,
    pub diameter_nm: i64,
    pub angle_mdeg: u32,
}

/// The size of the hole as drilled or cut, before plating. Informational; see [`Hole::findings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DrilledSize {
    pub width_nm: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<Tolerance>,
}

/// The diameter of the cutting tool the designer asks for: the drill of a circular hole, or
/// the router or drill tool that cuts an obround or rectangular one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSize {
    pub size_nm: i64,
}

/// A finished hole about the stack centre. `width_nm` and `length_nm` are the finished
/// size every consumer measures against; `drilled` and `tool` never replace them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hole {
    pub shape: HoleShape,
    pub width_nm: i64,
    /// Overall length of an obround or rectangular hole, including both ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_nm: Option<i64>,
    /// Optional corner radius of a rectangular hole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corner_radius_nm: Option<i64>,
    /// Counterclockwise rotation of the hole's length axis, independent of the lands.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rotation_mdeg: u32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub method: HoleMethod,
    pub plating: Plating,
    #[serde(default, skip_serializing_if = "is_default")]
    pub span: Span,
    /// Tolerance of the finished width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<Tolerance>,
    /// Tolerance of the finished length of an obround or rectangular hole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_tolerance: Option<Tolerance>,
    /// A plated press-fit hole, which has its own drill function and a tighter tolerance.
    #[serde(default, skip_serializing_if = "is_false")]
    pub press_fit: bool,
    /// The hole must stay open: it must not be filled or plugged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_open: bool,
    /// A plated hole that may straddle the board outline.
    #[serde(default, skip_serializing_if = "is_false")]
    pub castellated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub counterbore: Vec<Counterbore>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub countersink: Vec<Countersink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drilled: Option<DrilledSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolSize>,
}

/// Whether a finding blocks use of the hole or only informs the designer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocking,
    Warning,
}

/// One named consistency finding about a hole's optional drilled or tool size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HoleFinding {
    /// One of the names in [`finding`].
    pub code: &'static str,
    pub severity: Severity,
    /// The hole it concerns, such as `pad 3` or `mechanical hole 2`.
    pub hole: String,
    /// A readable sentence naming the values involved, in nanometres.
    pub message: String,
}

impl Hole {
    /// A finished circular hole with every optional field unset.
    pub fn circle(width_nm: i64, plating: Plating) -> Self {
        Self {
            shape: HoleShape::Circle,
            width_nm,
            length_nm: None,
            corner_radius_nm: None,
            rotation_mdeg: 0,
            method: HoleMethod::Mechanical,
            plating,
            span: Span::Through,
            tolerance: None,
            length_tolerance: None,
            press_fit: false,
            keep_open: false,
            castellated: false,
            counterbore: Vec::new(),
            countersink: Vec::new(),
            drilled: None,
            tool: None,
        }
    }

    /// Check the structure of the hole. The optional drilled and tool sizes are only bounded
    /// here; their relation to the finished size is reported by [`Self::findings`].
    ///
    /// Counterholes are allowed only on circular holes, at most one (bore or sink) per side,
    /// wider than the hole. Press-fit and castellated holes must be plated.
    pub fn validate(&self) -> Result<(), String> {
        let size = |value: i64| (1..=MAX_OFFSET_NM).contains(&value);
        if !size(self.width_nm) || self.rotation_mdeg >= FULL_TURN_MDEG {
            return Err("a hole needs a finished width of 1 nm to 100 mm and a rotation below 360000 millidegrees".into());
        }
        match (self.shape, self.length_nm, self.corner_radius_nm) {
            (HoleShape::Circle, None, None) => {}
            (HoleShape::Obround, Some(length), None) if (self.width_nm..=MAX_OFFSET_NM).contains(&length) => {}
            (HoleShape::Rect, Some(length), radius) if size(length) && radius.is_none_or(|r| (1..=self.width_nm.min(length) / 2).contains(&r)) => {}
            _ => {
                return Err("a circular hole has no length or corner radius; an obround hole is at least as long as wide; \
                     a rectangular hole has a length and at most a half-side corner radius"
                    .into());
            }
        }
        if self.tolerance.is_some_and(|t| !t.valid_for(self.width_nm))
            || self.length_tolerance.is_some_and(|t| self.length_nm.is_none_or(|length| !t.valid_for(length)))
        {
            return Err("a hole tolerance is non-negative, smaller than the size it applies to, and needs a length".into());
        }
        let plated = self.plating == Plating::Plated;
        if !plated && (self.press_fit || self.castellated) {
            return Err("press-fit and castellated holes must be plated".into());
        }
        let mut sides: Vec<Side> = self.counterbore.iter().map(|c| c.side).chain(self.countersink.iter().map(|c| c.side)).collect();
        sides.sort();
        if sides.windows(2).any(|pair| pair[0] == pair[1])
            || (!sides.is_empty() && self.shape != HoleShape::Circle)
            || self.counterbore.iter().any(|c| !(self.width_nm + 1..=MAX_OFFSET_NM).contains(&c.diameter_nm) || !size(c.depth_nm))
            || self
                .countersink
                .iter()
                .any(|c| !(self.width_nm + 1..=MAX_OFFSET_NM).contains(&c.diameter_nm) || !(1..HALF_TURN_MDEG).contains(&c.angle_mdeg))
        {
            return Err("counterbores and countersinks are on circular holes only, at most one per side, \
                 wider than the hole, with a positive depth or an angle below 180000 millidegrees"
                .into());
        }
        let bounded = |value: i64| value <= MAX_OFFSET_NM;
        let drilled_bounded = self.drilled.is_none_or(|d| {
            bounded(d.width_nm) && d.length_nm.is_none_or(bounded) && d.tolerance.is_none_or(|t| bounded(t.plus_nm) && bounded(t.minus_nm))
        });
        if !drilled_bounded || self.tool.is_some_and(|t| !bounded(t.size_nm)) {
            return Err("a drilled or tool size is at most 100 mm".into());
        }
        Ok(())
    }

    /// Report how the optional drilled and tool sizes relate to the finished size. Nominal
    /// values are compared exactly; tolerances take no part. `hole` names the hole in each
    /// finding. Equal drilled and finished sizes are allowed on a plated hole; a non-plated
    /// hole is not plated, so a stated drilled size must equal its finished size.
    pub fn findings(&self, hole: &str) -> Vec<HoleFinding> {
        let mut found = Vec::new();
        let mut report = |code, severity, message: String| found.push(HoleFinding { code, severity, hole: hole.into(), message });
        let blocking = Severity::Blocking;
        if let Some(tool) = self.tool
            && tool.size_nm <= 0
        {
            report(finding::EXTRA_SIZE_NOT_POSITIVE, blocking, format!("{hole}: tool size {} nm is not positive", tool.size_nm));
        }
        if let Some(drilled) = self.drilled {
            if drilled.width_nm <= 0 || drilled.length_nm.is_some_and(|length| length <= 0) {
                report(
                    finding::EXTRA_SIZE_NOT_POSITIVE,
                    blocking,
                    format!("{hole}: drilled size {} x {:?} nm is not positive", drilled.width_nm, drilled.length_nm),
                );
            }
            if let Some(t) = drilled.tolerance
                && (t.plus_nm < 0 || t.minus_nm < 0)
            {
                report(finding::TOLERANCE_NEGATIVE, blocking, format!("{hole}: drilled tolerance +{} / -{} nm is negative", t.plus_nm, t.minus_nm));
            }
            match (self.shape, drilled.length_nm) {
                (HoleShape::Obround | HoleShape::Rect, None) => {
                    report(finding::DRILLED_LENGTH_MISSING, blocking, format!("{hole}: the drilled size of a slot needs a length"));
                }
                (HoleShape::Circle, Some(length)) => {
                    report(finding::DRILLED_LENGTH_NOT_ALLOWED, blocking, format!("{hole}: a circular hole has no drilled length, found {length} nm"))
                }
                (HoleShape::Obround, Some(length)) if length < drilled.width_nm => report(
                    finding::DRILLED_LENGTH_BELOW_WIDTH,
                    blocking,
                    format!("{hole}: drilled length {length} nm is below drilled width {} nm", drilled.width_nm),
                ),
                _ => {}
            }
            let length_differs = |test: fn(i64, i64) -> bool| match (drilled.length_nm, self.length_nm) {
                (Some(drilled), Some(finished)) => test(drilled, finished),
                _ => false,
            };
            match self.plating {
                Plating::Plated if drilled.width_nm < self.width_nm || length_differs(|d, f| d < f) => report(
                    finding::DRILLED_BELOW_FINISHED,
                    blocking,
                    format!(
                        "{hole}: drilled size {} x {:?} nm is below finished size {} x {:?} nm",
                        drilled.width_nm, drilled.length_nm, self.width_nm, self.length_nm
                    ),
                ),
                Plating::NonPlated if drilled.width_nm != self.width_nm || length_differs(|d, f| d != f) => report(
                    finding::DRILLED_NOT_EQUAL_FINISHED,
                    blocking,
                    format!(
                        "{hole}: a non-plated hole is drilled at its finished size {} x {:?} nm, not {} x {:?} nm",
                        self.width_nm, self.length_nm, drilled.width_nm, drilled.length_nm
                    ),
                ),
                _ => {}
            }
        }
        if let Some(tool) = self.tool
            && self.shape != HoleShape::Circle
        {
            let cut = match self.drilled {
                Some(drilled) => drilled.length_nm.map_or(drilled.width_nm, |length| drilled.width_nm.min(length)),
                None => self.length_nm.map_or(self.width_nm, |length| self.width_nm.min(length)),
            };
            if cut > 0 && tool.size_nm > cut {
                report(
                    finding::SLOT_TOOL_WIDER_THAN_CUT,
                    Severity::Warning,
                    format!("{hole}: tool size {} nm is wider than the {cut} nm cut", tool.size_nm),
                );
            }
        }
        found
    }
}

/// Outline kinds of a land, mask or paste shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LandKind {
    Circle,
    Rect,
    Roundrect,
    ChamferedRect,
    Oval,
    Polygon,
}

/// A corner of a rectangle in its own unrotated frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}

/// A polygon vertex relative to the shape's offset point. A non-zero `arc_mdeg` makes the
/// edge to the next vertex a circular arc with that signed sweep (counterclockwise positive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Vertex {
    pub x_nm: i64,
    pub y_nm: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub arc_mdeg: i32,
}

/// A copper land or an explicit mask or paste opening. The offset moves it away from the
/// hole centre, which stays the pad anchor; `(0, 0)` is the default.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LandShape {
    pub shape: LandKind,
    /// Overall size; absent for a polygon, whose vertices give its extent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_x_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_y_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rotation_mdeg: u32,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub offset_x_nm: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub offset_y_nm: i64,
    /// Rounded rectangle: an absolute corner radius, or ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_nm: Option<i64>,
    /// ... a ratio of the short side that survives a resize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_ratio_ppm: Option<u32>,
    /// Chamfered rectangle: an absolute chamfer, or a ratio of the short side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chamfer_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chamfer_ratio_ppm: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub chamfered_corners: Vec<Corner>,
    /// Polygon outline, 3 to 256 vertices.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub vertices: Vec<Vertex>,
}

impl LandShape {
    /// A centred rectangular land with no rounding.
    pub fn rect(size_x_nm: i64, size_y_nm: i64) -> Self {
        Self {
            shape: LandKind::Rect,
            size_x_nm: Some(size_x_nm),
            size_y_nm: Some(size_y_nm),
            rotation_mdeg: 0,
            offset_x_nm: 0,
            offset_y_nm: 0,
            radius_nm: None,
            radius_ratio_ppm: None,
            chamfer_nm: None,
            chamfer_ratio_ppm: None,
            chamfered_corners: Vec::new(),
            vertices: Vec::new(),
        }
    }

    /// Check that exactly the parameters of the shape kind are present and bounded.
    /// A rounding or chamfer is at most half the short side; a circle has equal sides.
    pub fn validate(&self) -> Result<(), String> {
        let offset = |value: i64| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&value);
        if !offset(self.offset_x_nm) || !offset(self.offset_y_nm) || self.rotation_mdeg >= FULL_TURN_MDEG {
            return Err("a land offset is at most 100 mm and its rotation below 360000 millidegrees".into());
        }
        let rounding = self.radius_nm.is_some() || self.radius_ratio_ppm.is_some();
        let chamfer = self.chamfer_nm.is_some() || self.chamfer_ratio_ppm.is_some() || !self.chamfered_corners.is_empty();
        let valid = match (self.shape, self.size_x_nm, self.size_y_nm) {
            (LandKind::Polygon, None, None) => !rounding && !chamfer && self.valid_polygon(),
            (LandKind::Polygon, _, _) | (_, None, _) | (_, _, None) => false,
            (kind, Some(x), Some(y)) => {
                let size = |value: i64| (1..=MAX_OFFSET_NM).contains(&value);
                let half = x.min(y) / 2;
                let one_of = |absolute: Option<i64>, ratio: Option<u32>| match (absolute, ratio) {
                    (Some(value), None) => (1..=half).contains(&value),
                    (None, Some(ratio)) => (1..=HALF_RATIO_PPM).contains(&ratio),
                    _ => false,
                };
                size(x)
                    && size(y)
                    && self.vertices.is_empty()
                    && match kind {
                        LandKind::Circle => x == y && !rounding && !chamfer,
                        LandKind::Rect | LandKind::Oval => !rounding && !chamfer,
                        LandKind::Roundrect => !chamfer && one_of(self.radius_nm, self.radius_ratio_ppm),
                        LandKind::ChamferedRect => {
                            let mut corners = self.chamfered_corners.clone();
                            corners.sort();
                            corners.dedup();
                            !rounding
                                && one_of(self.chamfer_nm, self.chamfer_ratio_ppm)
                                && !self.chamfered_corners.is_empty()
                                && corners.len() == self.chamfered_corners.len()
                        }
                        LandKind::Polygon => false,
                    }
            }
        };
        if valid { Ok(()) } else { Err(format!("invalid {:?} land: its size, rounding, chamfer or vertices do not fit the shape", self.shape)) }
    }

    /// A polygon has 3 to 256 bounded vertices, distinct consecutive points and arcs below a full turn.
    fn valid_polygon(&self) -> bool {
        let n = self.vertices.len();
        let coordinate = |value: i64| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&value);
        (3..=MAX_POLYGON_VERTICES).contains(&n)
            && self.vertices.iter().all(|v| coordinate(v.x_nm) && coordinate(v.y_nm) && v.arc_mdeg.unsigned_abs() < FULL_TURN_MDEG)
            && (0..n).all(|i| {
                let (a, b) = (self.vertices[i], self.vertices[(i + 1) % n]);
                (a.x_nm, a.y_nm) != (b.x_nm, b.y_nm)
            })
    }
}

/// `same` repeats the component-side land; `none` leaves the layer without copper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LandRule {
    Same,
    None,
}

/// The copper of one layer purpose: a rule (`"same"`, `"none"`) or an explicit shape.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Land {
    Rule(LandRule),
    Shape(Box<LandShape>),
}

impl Default for Land {
    /// An inner layer without a stated land repeats the component-side land.
    fn default() -> Self {
        Self::Rule(LandRule::Same)
    }
}

impl Land {
    /// Validate an explicit shape; a rule needs no check.
    fn validate(&self) -> Result<(), String> {
        match self {
            Self::Rule(_) => Ok(()),
            Self::Shape(shape) => shape.validate(),
        }
    }

    /// The land leaves this layer without copper.
    fn is_none(&self) -> bool {
        matches!(self, Self::Rule(LandRule::None))
    }
}

/// A land for one inner copper layer, counted 1..n from the component side.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IndexedLand {
    pub index: u8,
    pub land: Land,
}

/// Lands per copper layer purpose. Footprints use purposes, so most libraries stay
/// independent of the board stack; `inner_by_index` is used only when inner lands differ.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lands {
    pub component_side: Land,
    pub inner: Land,
    pub opposite_side: Land,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub inner_by_index: Vec<IndexedLand>,
}

impl Lands {
    /// No copper on any layer purpose.
    pub fn none() -> Self {
        let none = Land::Rule(LandRule::None);
        Self { component_side: none.clone(), inner: none.clone(), opposite_side: none, inner_by_index: Vec::new() }
    }

    /// Every land, in component-side, inner, opposite-side and inner-index order.
    fn all(&self) -> impl Iterator<Item = &Land> {
        [&self.component_side, &self.inner, &self.opposite_side].into_iter().chain(self.inner_by_index.iter().map(|entry| &entry.land))
    }
}

/// Copper layer purposes of a footprint stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    ComponentSide,
    Inner,
    OppositeSide,
}

/// How a plane or pour connects to the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Connect {
    Relief,
    Direct,
    None,
}

/// A thermal or antipad override for one layer purpose. Absent fields leave the decision to
/// the pour or plane rule. A relief states its spokes, spoke width, gap and angle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaneConnection {
    pub purpose: Purpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<Connect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spokes: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoke_width_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_mdeg: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antipad_clearance_nm: Option<i64>,
}

impl PlaneConnection {
    /// A relief has all four relief values and the other modes none; something must be set.
    fn valid(&self) -> bool {
        let size = |value: Option<i64>| value.is_some_and(|v| (1..=MAX_OFFSET_NM).contains(&v));
        let relief_free = self.spokes.is_none() && self.spoke_width_nm.is_none() && self.gap_nm.is_none() && self.angle_mdeg.is_none();
        let relief_valid = self.spokes.is_some_and(|s| (1..=MAX_SPOKES).contains(&s))
            && size(self.spoke_width_nm)
            && size(self.gap_nm)
            && self.angle_mdeg.is_some_and(|a| a < FULL_TURN_MDEG);
        (self.connect.is_some() || self.antipad_clearance_nm.is_some())
            && self.antipad_clearance_nm.is_none_or(|c| (0..=MAX_OFFSET_NM).contains(&c))
            && if self.connect == Some(Connect::Relief) { relief_valid } else { relief_free }
    }
}

/// How a mask or paste opening is decided on one side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpeningMode {
    /// The board's mask or paste rule decides.
    #[default]
    Rule,
    /// A signed expansion from the pad or hole edge.
    Expansion,
    /// No opening: tented for mask, no paste.
    None,
    /// Explicit shapes in pad coordinates.
    Shapes,
}

/// The edge a mask or paste expansion is measured from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    #[default]
    Pad,
    Hole,
}

/// The mask or paste opening of one side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: OpeningMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expansion_nm: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Edge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub shapes: Vec<LandShape>,
}

impl Opening {
    /// Each mode carries exactly its own values; an expansion from the hole edge needs a hole.
    fn validate(&self, has_hole: bool) -> Result<(), String> {
        let valid = match self.mode {
            OpeningMode::Rule | OpeningMode::None => self.expansion_nm.is_none() && self.from.is_none() && self.shapes.is_empty(),
            OpeningMode::Expansion => {
                self.expansion_nm.is_some_and(|e| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&e))
                    && (has_hole || self.from != Some(Edge::Hole))
                    && self.shapes.is_empty()
            }
            OpeningMode::Shapes => self.expansion_nm.is_none() && self.from.is_none() && (1..=MAX_OPENING_SHAPES).contains(&self.shapes.len()),
        };
        if !valid {
            return Err("a mask or paste opening carries only the values of its mode, 1 to 64 shapes, and a hole edge only with a hole".into());
        }
        self.shapes.iter().try_for_each(LandShape::validate)
    }
}

/// Mask or paste openings per side; an absent side follows the board rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Openings {
    #[serde(default, skip_serializing_if = "is_default")]
    pub component_side: Opening,
    #[serde(default, skip_serializing_if = "is_default")]
    pub opposite_side: Opening,
}

/// The named library stack this one was copied from. The stack is always stored in full,
/// so a project opens without the template's library.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateRef {
    pub library: String,
    pub id: String,
    pub revision: u32,
}

/// At most one hole with its lands, plane connections and openings, about the stack centre.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PadStack {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole: Option<Hole>,
    pub lands: Lands,
    /// The default land of an inner layer where nothing connects.
    #[serde(default, skip_serializing_if = "is_default")]
    pub unconnected_inner: Land,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "nonempty")]
    pub thermal: Vec<PlaneConnection>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub mask: Openings,
    #[serde(default, skip_serializing_if = "is_default")]
    pub paste: Openings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<TemplateRef>,
}

impl PadStack {
    /// Check the record on its own. `numbered` says whether it is an electrical pad.
    ///
    /// A numbered stack cannot set `component_side` to `"same"` and must carry copper or an
    /// explicit mask/paste opening. Without a hole it is a surface pad with no inner or
    /// opposite-side copper or plane overrides; with one, the hole must be plated, because a
    /// non-plated hole never joins a net. An unnumbered stack is a free mechanical hole: a
    /// non-plated hole with no lands and no plane connections.
    pub fn validate(&self, numbered: bool) -> Result<(), String> {
        if let Some(hole) = &self.hole {
            hole.validate()?;
        }
        self.lands.all().chain([&self.unconnected_inner]).try_for_each(Land::validate)?;
        let mut indices: Vec<u8> = self.lands.inner_by_index.iter().map(|entry| entry.index).collect();
        indices.sort_unstable();
        indices.dedup();
        if indices.len() != self.lands.inner_by_index.len() || indices.iter().any(|i| !(1..=MAX_INNER_INDEX).contains(i)) {
            return Err(format!("inner layer indices are distinct and from 1 to {MAX_INNER_INDEX}"));
        }
        let mut purposes: Vec<Purpose> = self.thermal.iter().map(|entry| entry.purpose).collect();
        purposes.sort();
        purposes.dedup();
        if purposes.len() != self.thermal.len() || self.thermal.iter().any(|entry| !entry.valid()) {
            return Err("a stack has at most one plane connection per purpose, with complete relief values".into());
        }
        let has_hole = self.hole.is_some();
        for opening in [&self.mask.component_side, &self.mask.opposite_side, &self.paste.component_side, &self.paste.opposite_side] {
            opening.validate(has_hole)?;
        }
        if self.template.as_ref().is_some_and(|t| !valid_id(&t.library) || !valid_id(&t.id) || t.revision == 0) {
            return Err("a stack template names a valid library, id and revision".into());
        }
        let plating = self.hole.as_ref().map(|hole| hole.plating);
        let has_unconnected_inner_shape = matches!(self.unconnected_inner, Land::Shape(_));
        let has_copper = self.lands.all().any(|land| matches!(land, Land::Shape(_)));
        let has_explicit_opening = [&self.mask.component_side, &self.mask.opposite_side, &self.paste.component_side, &self.paste.opposite_side]
            .into_iter()
            .any(|opening| opening.mode == OpeningMode::Shapes);
        let valid = if numbered {
            !matches!(self.lands.component_side, Land::Rule(LandRule::Same))
                && (has_copper || has_explicit_opening)
                && match plating {
                    None => {
                        self.lands.inner.is_none()
                            && self.lands.opposite_side.is_none()
                            && self.lands.inner_by_index.is_empty()
                            && !has_unconnected_inner_shape
                            && self.thermal.iter().all(|entry| entry.purpose == Purpose::ComponentSide && !self.lands.component_side.is_none())
                    }
                    Some(plating) => plating == Plating::Plated,
                }
        } else {
            plating == Some(Plating::NonPlated) && self.lands.all().all(Land::is_none) && !has_unconnected_inner_shape && self.thermal.is_empty()
        };
        if !valid {
            return Err(if numbered {
                "a pad needs copper or an explicit opening (and component_side cannot be same); a surface pad has no other copper, and a pad's hole is plated".into()
            } else {
                "a mechanical hole without a pad number is non-plated and has no copper".into()
            });
        }
        Ok(())
    }
}

/// A stack placed in footprint coordinates. With a number it is an electrical pad in the same
/// namespace as the footprint's other pads; without one it is a free mechanical hole.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StackedPad {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub center: Point,
    pub stack: PadStack,
}

impl StackedPad {
    /// Project the centred, single-land SMD subset onto the board's existing copper model.
    /// Other geometry and process modes remain library-only rather than being silently ignored.
    pub(crate) fn surface_land(&self) -> Option<super::definition::RectPad> {
        use super::definition::{CopperBinding, PadShape, RectPad};
        let number = self.number.as_ref()?;
        let stack = &self.stack;
        let supported = |opening: &Opening| match opening.mode {
            OpeningMode::Rule => true,
            OpeningMode::None => opening.from.is_none() && opening.expansion_nm.is_none() && opening.shapes.is_empty(),
            OpeningMode::Expansion => {
                opening.from != Some(Edge::Hole) && opening.expansion_nm.is_some_and(|margin| (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&margin))
            }
            OpeningMode::Shapes => false,
        };
        if stack.hole.is_some()
            || !stack.lands.inner.is_none()
            || !stack.lands.opposite_side.is_none()
            || !stack.lands.inner_by_index.is_empty()
            || stack.unconnected_inner != Land::default()
            || !stack.thermal.is_empty()
            || stack.template.is_some()
            || !supported(&stack.mask.component_side)
            || !supported(&stack.paste.component_side)
            || stack.mask.opposite_side != Opening::default()
            || stack.paste.opposite_side != Opening::default()
        {
            return None;
        }
        let Land::Shape(shape) = &stack.lands.component_side else { return None };
        let (width_nm, height_nm) = (shape.size_x_nm?, shape.size_y_nm?);
        if shape.offset_x_nm != 0 || shape.offset_y_nm != 0 || !shape.rotation_mdeg.is_multiple_of(1000) {
            return None;
        }
        let outline = match shape.shape {
            LandKind::Circle => PadShape::Circle,
            LandKind::Rect => PadShape::Rectangle,
            LandKind::Roundrect => PadShape::RoundedRectangle,
            LandKind::Oval => PadShape::Oval,
            LandKind::ChamferedRect | LandKind::Polygon => return None,
        };
        // Keep a positive proportional corner rounded on the integer board grid. A land
        // narrower than 2 nm cannot represent any positive radius and pad.valid() refuses it.
        let corner_radius_nm = shape
            .radius_nm
            .or_else(|| shape.radius_ratio_ppm.map(|ratio| (width_nm.min(height_nm) * i64::from(ratio) / 1_000_000).max(1)))
            .unwrap_or(0);
        let pad = RectPad {
            number: number.clone(),
            center: self.center,
            width_nm,
            height_nm,
            rotation: u16::try_from(shape.rotation_mdeg / 1000).ok()?,
            shape: outline,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
        };
        pad.valid().then_some(pad)
    }
}

/// Read a list that is present only when it has entries. An absent field is the only encoding
/// of an empty list, so a saved record keeps its bytes and matches the schema's `minItems: 1`.
fn nonempty<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Vec<T>, D::Error> {
    let items = Vec::<T>::deserialize(deserializer)?;
    if items.is_empty() {
        return Err(serde::de::Error::custom("an empty list is written by omitting the field"));
    }
    Ok(items)
}

/// Omit a default-valued field so ordinary stacks stay small.
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Omit a false flag.
fn is_false(value: &bool) -> bool {
    !*value
}

/// Omit a zero angle.
fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// Omit a zero offset.
fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// Omit a straight polygon edge.
fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests;
