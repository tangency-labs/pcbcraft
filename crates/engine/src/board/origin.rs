//! The board's placement origin and the output frame shared by every manufacturing file.
//!
//! Board coordinates grow Y downward on screen. Outputs are written from the top with Y up and
//! measured from one named origin, so fabrication and placement files of the same board agree.
use super::{drawing::Drawing, view::BoardView};
use crate::{CommandError, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub mod check;

pub use self::check::{CHECK_OUTPUT_ORIGINS, MIXED_ORIGINS_CODE, MixedOriginFinding, OriginCheckReport, OutputOrigin, check_output_origins};

/// Replace the addressed board's placement origin, or restore the built-in one with null.
pub const SET_PLACEMENT_ORIGIN: &str = "pcb.set_placement_origin";
/// The saved vocabulary of a placement origin record.
const FORMAT: &str = "pcbcraft-origin/1";

/// The kind of coordinate origin recorded on a manufacturing output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    /// Board coordinate zero (0, 0).
    BoardOrigin,
    /// The board's or recipe's placement origin (e.g. outline lower-left or fixed point).
    PlacementOrigin,
    /// A drill-file coordinate origin.
    DrillOrigin,
    /// Absolute sheet/board coordinate origin.
    Absolute,
}

impl OriginKind {
    /// All serialized spellings of [`OriginKind`].
    pub const ALL: [&'static str; 4] = ["board_origin", "placement_origin", "drill_origin", "absolute"];

    /// The canonical serialized name of this origin kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BoardOrigin => "board_origin",
            Self::PlacementOrigin => "placement_origin",
            Self::DrillOrigin => "drill_origin",
            Self::Absolute => "absolute",
        }
    }
}

/// Distance units in an emitted file, independent of the recipe's selectable units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    Mm,
    In,
    /// IPC-D-356A CUST 0: one count is 2,540 nm.
    TenThousandthInch,
}

/// Axes for output distances from the datum, before any bottom-side reflection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axes {
    #[serde(rename = "x_right_y_up")]
    RightUp,
    #[serde(rename = "x_right_y_down")]
    RightDown,
}

/// Canonical coordinate origin recorded in a manufacturing output's manifest or report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginRecord {
    /// Which coordinate origin was used.
    pub kind: OriginKind,
    /// The origin point in board coordinates (integer nanometres, Y down).
    pub at: Point,
    /// Output distances, not the unit of `at`. Legacy records lack frame metadata.
    pub units: Option<Units>,
    pub axes: Option<Axes>,
    pub bottom_side: Option<BottomSide>,
}

impl OriginRecord {
    /// Construct an origin record with the given kind and board point.
    pub const fn new(kind: OriginKind, at: Point) -> Self {
        Self { kind, at, units: Some(Units::Mm), axes: Some(Axes::RightUp), bottom_side: Some(BottomSide::ViewedFromTop) }
    }

    /// The canonical board origin at (0, 0).
    pub const fn board_origin() -> Self {
        Self::new(OriginKind::BoardOrigin, Point { x_nm: 0, y_nm: 0 })
    }

    /// The physical board datum is already normalized to nm. Both documented axis
    /// changes and Frame::place's bottom reflection are about that datum: they change
    /// local vectors, never the board point. Never infer a missing convention.
    fn normalized(self) -> Option<Frame> {
        match (self.units?, self.axes?, self.bottom_side?) {
            (
                Units::Mm | Units::In | Units::TenThousandthInch,
                Axes::RightUp | Axes::RightDown,
                BottomSide::ViewedFromTop | BottomSide::ViewedFromBottom,
            ) => Some(Frame { origin: self.at }),
        }
    }

    pub(crate) fn with_bottom(self, bottom_side: BottomSide) -> Self {
        Self { bottom_side: Some(bottom_side), ..self }
    }

    /// Validate that the recorded origin point lies inside the board coordinate range.
    pub fn validate(&self) -> Result<(), String> {
        if !crate::wire::valid_point(&self.at) {
            return Err("The origin record point must lie inside the board coordinate range.".into());
        }
        Ok(())
    }

    /// Format the origin kind and point in millimetres for findings, drawings and reviews, for
    /// example `placement_origin (-5.000000 mm, 35.000000 mm)`.
    pub fn describe(self) -> String {
        format!("{} ({} mm, {} mm)", self.kind.as_str(), super::fabrication::mm(self.at.x_nm, 6), super::fabrication::mm(self.at.y_nm, 6))
    }
}

/// Where output coordinates are measured from. Requests and saved files are read through
/// the same strict path, so both refuse fields an anchor's kind does not use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "Value")]
pub enum Anchor {
    /// Board coordinate zero, the built-in default.
    BoardZero,
    /// The lower-left corner of the Board Outline's bounding box, followed when the outline changes.
    OutlineLowerLeft,
    /// A fixed point in board coordinates (integer nanometres, Y down).
    Point { x_nm: i64, y_nm: i64 },
}

/// The tagged form an anchor is read from before its fields are checked.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Tagged {
    BoardZero,
    OutlineLowerLeft,
    Point { x_nm: i64, y_nm: i64 },
}

impl TryFrom<Value> for Anchor {
    type Error = String;

    /// Read an anchor, refusing unknown kinds, fields its kind does not use and out-of-range
    /// points. Tagged unit variants would otherwise accept and drop extra fields.
    fn try_from(value: Value) -> Result<Self, String> {
        let anchor = match serde_json::from_value(value.clone()).map_err(|e| e.to_string())? {
            Tagged::BoardZero => Self::BoardZero,
            Tagged::OutlineLowerLeft => Self::OutlineLowerLeft,
            Tagged::Point { x_nm, y_nm } => Self::Point { x_nm, y_nm },
        };
        if serde_json::to_value(anchor).ok() != Some(value) {
            return Err("The placement origin has fields its kind does not use.".into());
        }
        anchor.validate()?;
        Ok(anchor)
    }
}

impl Anchor {
    /// A fixed point must lie inside the board coordinate range.
    pub(super) fn validate(self) -> Result<(), String> {
        match self {
            Self::Point { x_nm, y_nm } if !crate::wire::valid_point(&Point { x_nm, y_nm }) => {
                Err("The placement origin must lie inside the board coordinate range.".into())
            }
            _ => Ok(()),
        }
    }
}

/// The board's authored origin with a stable identity that outputs can name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// Supported vocabulary, currently pcbcraft-origin/1.
    pub format: String,
    /// Stable identity retained while the anchor changes.
    pub id: Uuid,
    /// What the origin is attached to.
    pub anchor: Anchor,
}

impl Origin {
    /// Unsupported versions, nil identities and out-of-range points are refused on load.
    pub fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT || self.id.is_nil() {
            return Err("Unsupported placement origin format or invalid origin identity.".into());
        }
        self.anchor.validate()
    }
}

/// Where the origin was selected for the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// No origin is saved; outputs use board zero.
    Builtin,
    /// The board's saved origin, qualified by its UUID.
    Board { origin: Uuid },
    /// An explicit origin chosen for one fabrication run.
    OutputSetup,
    /// An explicit origin saved on an output recipe, qualified by its UUID.
    Recipe { recipe: Uuid },
}

/// The origin an output used: what it is attached to, where that is, and the axis convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Resolved {
    /// The authored or built-in anchor.
    pub anchor: Anchor,
    /// Where the anchor came from.
    pub source: Source,
    /// The anchor's location in board coordinates (Y down).
    pub at: Point,
    /// Output axes: always "x_right_y_up", seen from the top.
    pub axes: &'static str,
}

impl Resolved {
    /// The transform from board coordinates to this origin's output frame.
    pub fn frame(self) -> Frame {
        Frame { origin: self.at }
    }

    /// The canonical origin record for manifests, reports and cross-output origin checks.
    /// Validates the point against the board coordinate range so producers never emit a
    /// manifest record that readers reject.
    pub fn record(self) -> Result<OriginRecord, String> {
        let record = match self.anchor {
            Anchor::BoardZero => OriginRecord::board_origin(),
            Anchor::OutlineLowerLeft | Anchor::Point { .. } => OriginRecord::new(OriginKind::PlacementOrigin, self.at),
        };
        record.validate()?;
        Ok(record)
    }
}

/// Board-to-output coordinates: shift to the origin, then point Y up as seen from the top.
/// Top-side rotations need no change; counterclockwise on screen is counterclockwise seen from
/// the top. [`Frame::place`] writes bottom-side placements under a [`BottomSide`] convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    origin: Point,
}

impl Frame {
    /// Board zero, the frame used when no origin has been chosen.
    pub const BOARD_ZERO: Self = Self { origin: Point { x_nm: 0, y_nm: 0 } };

    /// Express a board point in output coordinates. Exact: both inputs are bounded by the board
    /// coordinate range, so the difference cannot overflow.
    pub fn to_output(self, point: Point) -> Point {
        Point { x_nm: point.x_nm - self.origin.x_nm, y_nm: self.origin.y_nm - point.y_nm }
    }

    /// Express an analytic board point, in fractional nanometres, in output coordinates without
    /// rounding: the same shift and Y flip as [`Self::to_output`].
    pub fn to_output_nm(self, [x, y]: [f64; 2]) -> [f64; 2] {
        [x - self.origin.x_nm as f64, self.origin.y_nm as f64 - y]
    }

    /// Express an analytic output point, in fractional nanometres, in board coordinates: the
    /// inverse of [`Self::to_output_nm`], used to locate a refused output feature on the board.
    pub fn to_board_nm(self, [x, y]: [f64; 2]) -> [f64; 2] {
        [x + self.origin.x_nm as f64, self.origin.y_nm as f64 - y]
    }

    /// Express a footprint placement in output terms. Top-side placements keep the output X
    /// and the board rotation under both conventions; `convention` decides how bottom-side rows
    /// are written.
    /// Any rotation is reduced to 0 through 359. Exact for points within the board coordinate
    /// range, which every placement and origin is.
    pub fn place(self, at: Point, rotation: u16, on_bottom: bool, convention: BottomSide) -> Placed {
        let at = self.to_output(at);
        let rotation = rotation % 360;
        match (on_bottom, convention) {
            (false, _) | (true, BottomSide::ViewedFromTop) => Placed { at, rotation },
            (true, BottomSide::ViewedFromBottom) => Placed { at: Point { x_nm: -at.x_nm, y_nm: at.y_nm }, rotation: (360 - rotation) % 360 },
        }
    }
}

/// How placement rows of bottom-side parts are written. Top-side rows are the same in both.
///
/// A bottom placement at board rotation `r` is its library footprint with local X mirrored and
/// then turned `r` counterclockwise, seen from the top.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BottomSide {
    /// Seen from the top like every other row: X is not mirrored and the rotation is the board
    /// rotation, counterclockwise from the top; the mirror is implied by the side. Positive
    /// rotation stays counterclockwise as viewed from the top on the bottom side as well
    /// (IPC-2581, 3.3.2).
    #[default]
    ViewedFromTop,
    /// Seen from below, as the part sits on the bottom of the board: X is negated about the
    /// origin and the rotation is counterclockwise seen from below, `(360 - r) mod 360`. Seen
    /// this way the part is its unmirrored library footprint at that rotation.
    ViewedFromBottom,
}

/// A footprint placement in an output frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Placed {
    /// The placement point in output coordinates (integer nanometres).
    pub at: Point,
    /// Counterclockwise whole degrees from the library zero orientation in the convention's view,
    /// 0 through 359.
    pub rotation: u16,
}

impl<'a> BoardView<'a> {
    /// The origin saved on this board, if one has been authored.
    pub fn authored_placement_origin(self) -> Option<&'a Origin> {
        self.project().board.placement_origin.as_ref()
    }

    /// Resolve the placement origin without changing the board. Without a saved origin this is
    /// board zero. An outline-attached origin needs Board Outline geometry and fails without it.
    pub fn placement_origin(self) -> Result<Resolved, String> {
        self.resolve_output_origin(None, None)
    }

    /// Prefer a configured anchor over the board's, measuring either against the plotted profile when supplied.
    pub(super) fn resolve_output_origin(self, configured: Option<(Anchor, Source)>, plotted: Option<&[Drawing]>) -> Result<Resolved, String> {
        let (anchor, source) = configured.unwrap_or_else(|| {
            self.authored_placement_origin()
                .map_or((Anchor::BoardZero, Source::Builtin), |origin| (origin.anchor, Source::Board { origin: origin.id }))
        });
        let at = match anchor {
            Anchor::BoardZero => Point { x_nm: 0, y_nm: 0 },
            Anchor::Point { x_nm, y_nm } => Point { x_nm, y_nm },
            Anchor::OutlineLowerLeft => {
                let bounds = match plotted {
                    Some(profile) => Self::drawing_bounds(profile),
                    None => {
                        // Without a plotted profile use the whole board, falling back to raw geometry while editing.
                        let mut profile = self.profile_drawings().unwrap_or_default();
                        profile.retain(|drawing| drawing.closed);
                        Self::drawing_bounds(&profile).or_else(|| self.outline_bounds())
                    }
                };
                let (min, max) = bounds.ok_or("Draw a Board Outline before using its lower-left corner as the placement origin.")?;
                Point { x_nm: min.x_nm, y_nm: max.y_nm }
            }
        };
        if !crate::wire::valid_point(&at) {
            return Err("The placement origin must lie inside the board coordinate range.".into());
        }
        Ok(Resolved { anchor, source, at, axes: "x_right_y_up" })
    }
}

/// Missing fields mean an unverified frame, not a default origin. Still reject
/// misspelled fields, malformed values and unsupported conventions.
pub(crate) fn read_record<'de, D: serde::Deserializer<'de>>(reader: D) -> Result<Option<OriginRecord>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Coordinates {
        x_nm: Option<i64>,
        y_nm: Option<i64>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        kind: Option<OriginKind>,
        at: Option<Coordinates>,
        units: Option<Units>,
        axes: Option<Axes>,
        bottom_side: Option<BottomSide>,
    }
    Ok(Option::<Record>::deserialize(reader)?.and_then(|record| {
        let at = record.at?;
        Some(OriginRecord {
            kind: record.kind?,
            at: Point { x_nm: at.x_nm?, y_nm: at.y_nm? },
            units: record.units,
            axes: record.axes,
            bottom_side: record.bottom_side,
        })
    }))
}

/// JSON Schema for one canonical [`OriginRecord`].
pub(crate) fn record_schema() -> Value {
    let coordinate = json!({"type":"integer","minimum":-crate::schematic::MAX_CENTER_NM,"maximum":crate::schematic::MAX_CENTER_NM});
    json!({
        "type":["object","null"],
        "properties":{
            "kind":{"type":"string","enum":OriginKind::ALL},
            "units":{"enum":["mm","in","ten_thousandth_inch",null]},
            "axes":{"enum":["x_right_y_up","x_right_y_down",null]},
            "bottom_side":{"enum":["viewed_from_top","viewed_from_bottom",null]},
            "at":{"type":"object","properties":{"x_nm":coordinate,"y_nm":coordinate},"additionalProperties":false}
        },
        "additionalProperties":false
    })
}

/// The shared catalog accepts one anchor object or null.
pub(crate) fn schema() -> Value {
    let coordinate = json!({"type":"integer","minimum":-crate::schematic::MAX_CENTER_NM,"maximum":crate::schematic::MAX_CENTER_NM});
    json!({"oneOf":[
        {"type":"null"},
        {"type":"object","properties":{"kind":{"const":"board_zero"}},"required":["kind"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"outline_lower_left"}},"required":["kind"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"point"},"x_nm":coordinate,"y_nm":coordinate},"required":["kind","x_nm","y_nm"],"additionalProperties":false}
    ]})
}

/// Parse a request's anchor, refusing unknown kinds, extra fields and out-of-range points.
pub(crate) fn parse(value: &Value) -> Result<Option<Anchor>, String> {
    if value.is_null() {
        return Ok(None);
    }
    Anchor::try_from(value.clone()).map(Some)
}

impl Session {
    /// Replace the board's placement origin in one revision-checked undo step, keeping an
    /// existing origin UUID. Null removes it. Repeating the current anchor or resetting a board
    /// without one does not advance history.
    pub(crate) fn set_placement_origin(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let next = match parse(&params["origin"]).map_err(CommandError::InvalidParams)? {
            None => None,
            Some(anchor) if project.board.placement_origin.as_ref().is_some_and(|origin| origin.anchor == anchor) => return Ok(()),
            Some(anchor) => Some(Origin {
                format: FORMAT.into(),
                id: match &project.board.placement_origin {
                    Some(origin) => origin.id,
                    None => crate::fresh_id()?,
                },
                anchor,
            }),
        };
        if project.board.placement_origin == next {
            return Ok(());
        }
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.board).placement_origin = next;
        self.change(candidate)
    }
}

#[cfg(test)]
mod tests;
