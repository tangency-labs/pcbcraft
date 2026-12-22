//! Grid and circular placement arrays of unlocked board footprints. Each copy receives a new
//! stable footprint identity and its own new schematic counterpart via [`BoardFragment`], keeping
//! the source side and rotation (plus the step angle for rotated circular arrays) with 1 nm
//! placement precision.

use super::require_unlocked_placements;
use crate::{
    CommandError, Project, Session,
    board::{
        Footprint,
        clipboard::{BoardFragment, BoardSelection, CopyPlacement, PlacedCopy},
        drc::CourtyardOverlaps,
        relations::Prepared,
    },
    schematic::{MAX_CENTER_NM, Point, wiring::parse_id},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::PI,
};

/// Command ID for placing grid or circular arrays of footprints.
pub const PLACE_FOOTPRINT_ARRAY: &str = "pcb.place_footprint_array";

/// Maximum number of source footprints in one array selection.
pub const MAX_SOURCE_FOOTPRINTS: usize = 64;
/// Maximum number of array instances (`rows * columns` or `count`), including the source slot.
pub const MAX_ARRAY_SLOTS: usize = 256;
/// Maximum number of newly created footprints in one array command.
pub const MAX_ADDED_FOOTPRINTS: usize = 512;
/// Maximum magnitude of a grid pitch in nanometers.
pub const MAX_PITCH_NM: i64 = 2 * MAX_CENTER_NM;

const TURN_MDEG: i64 = 360_000;
const HALF_SQRT_3: f64 = 0.866_025_403_784_438_6;

/// Supported footprint array modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayKind {
    Grid,
    Circular,
}

impl ArrayKind {
    pub const ALL: &[&str] = &["grid", "circular"];

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "grid" => Some(Self::Grid),
            "circular" => Some(Self::Circular),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Circular => "circular",
        }
    }
}

/// Coordinate frame used for array references such as circular array center.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoordinateFrame {
    #[default]
    BoardZero,
    PlacementOrigin,
}

impl CoordinateFrame {
    pub const ALL: &[&str] = &["board_zero", "placement_origin"];

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "board_zero" => Some(Self::BoardZero),
            "placement_origin" => Some(Self::PlacementOrigin),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BoardZero => "board_zero",
            Self::PlacementOrigin => "placement_origin",
        }
    }
}

/// Which corner of a grid array is anchored at the source selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridAnchor {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl GridAnchor {
    pub const ALL: &[&str] = &["top_left", "top_right", "bottom_left", "bottom_right"];

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "top_left" => Some(Self::TopLeft),
            "top_right" => Some(Self::TopRight),
            "bottom_left" => Some(Self::BottomLeft),
            "bottom_right" => Some(Self::BottomRight),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }

    /// Column and row direction signs `(col_sign, row_sign)` from slot `(0, 0)` on the board,
    /// where board +X goes right and board +Y goes down.
    const fn signs(self) -> (i128, i128) {
        match self {
            Self::TopLeft => (1, 1),
            Self::TopRight => (-1, 1),
            Self::BottomLeft => (1, -1),
            Self::BottomRight => (-1, -1),
        }
    }
}

pub(crate) fn footprint_ids_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": MAX_SOURCE_FOOTPRINTS,
        "uniqueItems": true,
        "items": {"type": "string", "pattern": "^footprint-[1-9][0-9]*$"}
    })
}

pub(crate) fn kind_schema() -> Value {
    json!({"type": "string", "enum": ArrayKind::ALL})
}

pub(crate) fn coordinate_frame_schema() -> Value {
    json!({"type": "string", "enum": CoordinateFrame::ALL})
}

pub(crate) fn grid_axis_schema() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_ARRAY_SLOTS})
}

pub(crate) fn pitch_schema() -> Value {
    json!({"type": "integer", "minimum": -MAX_PITCH_NM, "maximum": MAX_PITCH_NM})
}

pub(crate) fn grid_anchor_schema() -> Value {
    json!({"type": "string", "enum": GridAnchor::ALL})
}

pub(crate) fn circular_count_schema() -> Value {
    json!({"type": "integer", "minimum": 2, "maximum": MAX_ARRAY_SLOTS})
}

pub(crate) fn valid_footprint_ids(value: &Value) -> bool {
    let Some(items) = value.as_array() else { return false };
    if items.is_empty() || items.len() > MAX_SOURCE_FOOTPRINTS {
        return false;
    }
    let mut seen = BTreeSet::new();
    items.iter().all(|item| item.as_str().and_then(|text| parse_id(text, "footprint-")).is_some_and(|id| seen.insert(id)))
}

pub(crate) fn valid_kind(value: &Value) -> bool {
    value.as_str().and_then(ArrayKind::parse).is_some()
}

pub(crate) fn valid_coordinate_frame(value: &Value) -> bool {
    value.as_str().and_then(CoordinateFrame::parse).is_some()
}

pub(crate) fn valid_grid_axis(value: &Value) -> bool {
    value.as_u64().is_some_and(|n| (1..=MAX_ARRAY_SLOTS as u64).contains(&n))
}

pub(crate) fn valid_pitch(value: &Value) -> bool {
    value.as_i64().is_some_and(|n| (-MAX_PITCH_NM..=MAX_PITCH_NM).contains(&n))
}

pub(crate) fn valid_grid_anchor(value: &Value) -> bool {
    value.as_str().and_then(GridAnchor::parse).is_some()
}

pub(crate) fn valid_circular_count(value: &Value) -> bool {
    value.as_u64().is_some_and(|n| (2..=MAX_ARRAY_SLOTS as u64).contains(&n))
}

#[derive(Clone, Copy, Debug)]
enum SlotMeta {
    Grid { row: usize, column: usize },
    Circular { index: usize, angle_mdeg: i64 },
}

impl SlotMeta {
    fn describe(self) -> String {
        match self {
            Self::Grid { row, column } => format!("row {row}, column {column}"),
            Self::Circular { index, .. } => format!("copy {index}"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum ArraySpec {
    Grid { rows: usize, columns: usize, row_pitch_nm: i64, column_pitch_nm: i64, anchor: GridAnchor },
    Circular { count: usize, center: Point, step_mdeg: Option<i64>, clockwise: bool, rotate_copies: bool },
}

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::InvalidParams(message.into())
}

fn footprint_label(project: &Project, footprint: &Footprint) -> String {
    match footprint.reference_on(project) {
        Some(reference) if !reference.is_empty() => format!("{reference} (footprint-{})", footprint.id),
        _ => format!("footprint-{}", footprint.id),
    }
}

fn parse_point(value: &Value, name: &str) -> Result<Point, CommandError> {
    let x_nm = value.get("x_nm").and_then(Value::as_i64).ok_or_else(|| invalid(format!("{name}.x_nm must be an integer")))?;
    let y_nm = value.get("y_nm").and_then(Value::as_i64).ok_or_else(|| invalid(format!("{name}.y_nm must be an integer")))?;
    if !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&x_nm) || !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(&y_nm) {
        return Err(invalid(format!("{name} is outside board coordinate bounds")));
    }
    Ok(Point { x_nm, y_nm })
}

fn parse_spec(params: &Value, source_count: usize) -> Result<(CoordinateFrame, ArraySpec), CommandError> {
    let kind = params.get("kind").and_then(Value::as_str).and_then(ArrayKind::parse).ok_or_else(|| invalid("kind must be grid or circular"))?;
    let frame = match params.get("coordinate_frame") {
        None | Some(Value::Null) => CoordinateFrame::BoardZero,
        Some(value) => {
            value.as_str().and_then(CoordinateFrame::parse).ok_or_else(|| invalid("coordinate_frame must be board_zero or placement_origin"))?
        }
    };
    let present = |name: &str| params.get(name).is_some_and(|v| !v.is_null());

    match kind {
        ArrayKind::Grid => {
            for forbidden in ["count", "center", "step_mdeg", "clockwise", "rotate_copies"] {
                if present(forbidden) {
                    return Err(invalid(format!("{forbidden} applies only to circular arrays")));
                }
            }
            let rows = params
                .get("rows")
                .and_then(Value::as_u64)
                .filter(|&n| (1..=MAX_ARRAY_SLOTS as u64).contains(&n))
                .ok_or_else(|| invalid(format!("rows must be an integer from 1 to {MAX_ARRAY_SLOTS}")))? as usize;
            let columns = params
                .get("columns")
                .and_then(Value::as_u64)
                .filter(|&n| (1..=MAX_ARRAY_SLOTS as u64).contains(&n))
                .ok_or_else(|| invalid(format!("columns must be an integer from 1 to {MAX_ARRAY_SLOTS}")))? as usize;
            let total_slots = rows.checked_mul(columns).ok_or_else(|| invalid("grid size overflows"))?;
            if total_slots < 2 {
                return Err(invalid("a grid array requires at least 2 slots (rows * columns >= 2)"));
            }
            if total_slots > MAX_ARRAY_SLOTS {
                return Err(invalid(format!("grid array slots ({total_slots}) exceed the maximum of {MAX_ARRAY_SLOTS}")));
            }
            let added = (total_slots - 1).saturating_mul(source_count);
            if added > MAX_ADDED_FOOTPRINTS {
                return Err(invalid(format!("array would add {added} footprints, exceeding the maximum of {MAX_ADDED_FOOTPRINTS}")));
            }
            let row_pitch_nm = match params.get("row_pitch_nm") {
                None | Some(Value::Null) if rows == 1 => 0,
                Some(value) => value
                    .as_i64()
                    .filter(|&n| (-MAX_PITCH_NM..=MAX_PITCH_NM).contains(&n))
                    .ok_or_else(|| invalid("row_pitch_nm must be a valid nanometer pitch"))?,
                _ => return Err(invalid("row_pitch_nm is required when rows > 1")),
            };
            let column_pitch_nm = match params.get("column_pitch_nm") {
                None | Some(Value::Null) if columns == 1 => 0,
                Some(value) => value
                    .as_i64()
                    .filter(|&n| (-MAX_PITCH_NM..=MAX_PITCH_NM).contains(&n))
                    .ok_or_else(|| invalid("column_pitch_nm must be a valid nanometer pitch"))?,
                _ => return Err(invalid("column_pitch_nm is required when columns > 1")),
            };
            if rows > 1 && row_pitch_nm == 0 {
                return Err(invalid("row_pitch_nm must be nonzero when rows > 1"));
            }
            if columns > 1 && column_pitch_nm == 0 {
                return Err(invalid("column_pitch_nm must be nonzero when columns > 1"));
            }
            let anchor = match params.get("anchor") {
                None | Some(Value::Null) => GridAnchor::TopLeft,
                Some(value) => value
                    .as_str()
                    .and_then(GridAnchor::parse)
                    .ok_or_else(|| invalid("anchor must be top_left, top_right, bottom_left or bottom_right"))?,
            };
            Ok((frame, ArraySpec::Grid { rows, columns, row_pitch_nm, column_pitch_nm, anchor }))
        }
        ArrayKind::Circular => {
            for forbidden in ["rows", "columns", "row_pitch_nm", "column_pitch_nm", "anchor"] {
                if present(forbidden) {
                    return Err(invalid(format!("{forbidden} applies only to grid arrays")));
                }
            }
            let count = params
                .get("count")
                .and_then(Value::as_u64)
                .filter(|&n| (2..=MAX_ARRAY_SLOTS as u64).contains(&n))
                .ok_or_else(|| invalid(format!("count must be an integer from 2 to {MAX_ARRAY_SLOTS}")))? as usize;
            let added = (count - 1).saturating_mul(source_count);
            if added > MAX_ADDED_FOOTPRINTS {
                return Err(invalid(format!("array would add {added} footprints, exceeding the maximum of {MAX_ADDED_FOOTPRINTS}")));
            }
            let center_val = params.get("center").filter(|v| !v.is_null()).ok_or_else(|| invalid("center is required for circular arrays"))?;
            let center = parse_point(center_val, "center")?;
            let step_mdeg = match params.get("step_mdeg") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let step = value
                        .as_i64()
                        .filter(|&s| (1..TURN_MDEG).contains(&s))
                        .ok_or_else(|| invalid("step_mdeg must be an integer from 1 to 359999"))?;
                    if step.saturating_mul((count - 1) as i64) >= TURN_MDEG {
                        return Err(invalid("the step takes the footprints past a full turn; use a smaller step or an even spread"));
                    }
                    Some(step)
                }
            };
            let clockwise = match params.get("clockwise") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(flag)) => *flag,
                _ => return Err(invalid("clockwise must be a boolean")),
            };
            let rotate_copies = match params.get("rotate_copies") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(flag)) => *flag,
                _ => return Err(invalid("rotate_copies must be a boolean")),
            };
            Ok((frame, ArraySpec::Circular { count, center, step_mdeg, clockwise, rotate_copies }))
        }
    }
}

/// Exact `(cos, sin)` for 30°-multiple angles (exact integers for multiples of 90°, exact `±0.5`
/// and `±sqrt(3)/2` for odd 30° multiples), falling back to `f64` radians otherwise.
#[derive(Clone, Copy)]
enum Trig {
    Exact90 { cos: i128, sin: i128 },
    Float { cos: f64, sin: f64 },
}

fn trig_from_thirty_step(step: usize) -> Trig {
    match step % 12 {
        1 => Trig::Float { cos: HALF_SQRT_3, sin: 0.5 },
        2 => Trig::Float { cos: 0.5, sin: HALF_SQRT_3 },
        3 => Trig::Exact90 { cos: 0, sin: 1 },
        4 => Trig::Float { cos: -0.5, sin: HALF_SQRT_3 },
        5 => Trig::Float { cos: -HALF_SQRT_3, sin: 0.5 },
        6 => Trig::Exact90 { cos: -1, sin: 0 },
        7 => Trig::Float { cos: -HALF_SQRT_3, sin: -0.5 },
        8 => Trig::Float { cos: -0.5, sin: -HALF_SQRT_3 },
        9 => Trig::Exact90 { cos: 0, sin: -1 },
        10 => Trig::Float { cos: 0.5, sin: -HALF_SQRT_3 },
        11 => Trig::Float { cos: HALF_SQRT_3, sin: -0.5 },
        _ => Trig::Exact90 { cos: 1, sin: 0 },
    }
}

/// Rotate board-space offset `(dx, dy)` counterclockwise by `trig` on a Y-down board, returning
/// the new board position centered on `center` if it fits in `[-MAX_CENTER_NM, MAX_CENTER_NM]`.
fn rotate_board_point(center: Point, dx: i128, dy: i128, trig: Trig) -> Option<Point> {
    let (rx, ry) = match trig {
        Trig::Exact90 { cos, sin } => (dx * cos + dy * sin, dy * cos - dx * sin),
        Trig::Float { cos, sin } => {
            let x = (dx as f64) * cos + (dy as f64) * sin;
            let y = (dy as f64) * cos - (dx as f64) * sin;
            (x.round() as i128, y.round() as i128)
        }
    };
    let nx = (center.x_nm as i128).checked_add(rx)?;
    let ny = (center.y_nm as i128).checked_add(ry)?;
    let limit = MAX_CENTER_NM as i128;
    if !(-limit..=limit).contains(&nx) || !(-limit..=limit).contains(&ny) {
        return None;
    }
    Some(Point { x_nm: nx as i64, y_nm: ny as i64 })
}

/// Compute `(trig, ccw_angle_mdeg, rotation_delta_deg)` for circular slot `index` (`1..count`).
fn circular_step_angle(index: usize, count: usize, step_mdeg: Option<i64>, clockwise: bool) -> (Trig, i64, u16) {
    match step_mdeg {
        Some(step) => {
            let signed = (index as i64) * step * if clockwise { -1 } else { 1 };
            let ccw = signed.rem_euclid(TURN_MDEG);
            let trig = if ccw % 30_000 == 0 {
                trig_from_thirty_step((ccw / 30_000) as usize)
            } else {
                let rad = (ccw as f64) * (PI / 180_000.0);
                Trig::Float { cos: rad.cos(), sin: rad.sin() }
            };
            let rot_deg = (((ccw + 500) / 1000) % 360) as u16;
            (trig, ccw, rot_deg)
        }
        None => {
            let num = if clockwise { count - index } else { index };
            let trig = if (12 * num).is_multiple_of(count) {
                trig_from_thirty_step((12 * num) / count)
            } else {
                let rad = (2.0 * PI) * (num as f64) / (count as f64);
                Trig::Float { cos: rad.cos(), sin: rad.sin() }
            };
            let ccw = (((TURN_MDEG as u128) * (num as u128) + (count as u128) / 2) / (count as u128)) as i64 % TURN_MDEG;
            let rot_deg = (((360_u128 * (num as u128) + (count as u128) / 2) / (count as u128)) % 360) as u16;
            (trig, ccw, rot_deg)
        }
    }
}

fn is_dry_run(params: &Value) -> bool {
    params.get("dry_run").and_then(Value::as_bool).unwrap_or(false)
}

impl Session {
    /// Plan a grid or circular footprint placement array without mutating the open session.
    /// Returns the prepared candidate snapshot, the full `placement` report, and any courtyard
    /// overlaps introduced by the newly placed copies.
    pub(crate) fn plan_footprint_array(&self, params: &Value) -> Result<(Prepared, Value, CourtyardOverlaps), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| invalid("board unavailable"))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;

        let requested = params
            .get("footprints")
            .and_then(Value::as_array)
            .filter(|items| !items.is_empty() && items.len() <= MAX_SOURCE_FOOTPRINTS)
            .ok_or_else(|| invalid(format!("footprints must list 1 to {MAX_SOURCE_FOOTPRINTS} unique footprint IDs")))?;

        let mut source_ids = Vec::with_capacity(requested.len());
        let mut seen = BTreeSet::new();
        for item in requested {
            let text = item.as_str().ok_or_else(|| invalid("footprints must contain footprint ID strings"))?;
            let id = parse_id(text, "footprint-").ok_or_else(|| invalid(format!("invalid footprint ID `{text}`")))?;
            if !seen.insert(id) {
                return Err(invalid(format!("duplicate footprint ID `{text}`")));
            }
            source_ids.push(id);
        }

        let by_id: BTreeMap<u64, &Footprint> = project.board.footprints.iter().map(|f| (f.id, f)).collect();
        let mut sources = Vec::with_capacity(source_ids.len());
        for &id in &source_ids {
            let footprint = by_id.get(&id).copied().ok_or_else(|| CommandError::NotFound(format!("unknown footprint `footprint-{id}`")))?;
            sources.push(footprint);
        }

        require_unlocked_placements(project, sources.iter().copied().map(Some))?;

        for footprint in &sources {
            if footprint.schematic_owner().is_none() {
                let label = footprint_label(project, footprint);
                return Err(invalid(format!("Footprint {label} has no schematic counterpart and cannot be arrayed.")));
            }
        }

        let (frame, spec) = parse_spec(params, sources.len())?;
        let origin_at = match frame {
            CoordinateFrame::BoardZero => Point { x_nm: 0, y_nm: 0 },
            CoordinateFrame::PlacementOrigin => view.placement_origin().map_err(invalid)?.at,
        };

        let limit = MAX_CENTER_NM as i128;
        let mut slot_metas = Vec::new();
        let mut slots: Vec<Vec<CopyPlacement>> = Vec::new();
        let mut resolved_board_center: Option<Point> = None;

        match spec {
            ArraySpec::Grid { rows, columns, row_pitch_nm, column_pitch_nm, anchor } => {
                let (col_sign, row_sign) = anchor.signs();
                for row in 0..rows {
                    for column in 0..columns {
                        if row == 0 && column == 0 {
                            continue;
                        }
                        let meta = SlotMeta::Grid { row, column };
                        let dx = (column as i128) * col_sign * (column_pitch_nm as i128);
                        let dy = (row as i128) * row_sign * (row_pitch_nm as i128);
                        let mut slot = Vec::with_capacity(sources.len());
                        for footprint in &sources {
                            let nx = (footprint.x_nm as i128).checked_add(dx);
                            let ny = (footprint.y_nm as i128).checked_add(dy);
                            let (Some(nx), Some(ny)) = (nx, ny) else {
                                let label = footprint_label(project, footprint);
                                return Err(invalid(format!(
                                    "Copy of {label} at {} would land outside the board coordinate range.",
                                    meta.describe()
                                )));
                            };
                            if !(-limit..=limit).contains(&nx) || !(-limit..=limit).contains(&ny) {
                                let label = footprint_label(project, footprint);
                                return Err(invalid(format!(
                                    "Copy of {label} at {} would land outside the board coordinate range.",
                                    meta.describe()
                                )));
                            }
                            slot.push(CopyPlacement {
                                source_footprint: footprint.id,
                                at: Point { x_nm: nx as i64, y_nm: ny as i64 },
                                rotation: footprint.rotation,
                            });
                        }
                        slot_metas.push(meta);
                        slots.push(slot);
                    }
                }
            }
            ArraySpec::Circular { count, center, step_mdeg, clockwise, rotate_copies } => {
                let bx = (origin_at.x_nm as i128).checked_add(center.x_nm as i128);
                let by = (origin_at.y_nm as i128).checked_add(center.y_nm as i128);
                let (Some(bx), Some(by)) = (bx, by) else {
                    return Err(invalid("circular array center lies outside the board coordinate range"));
                };
                if !(-limit..=limit).contains(&bx) || !(-limit..=limit).contains(&by) {
                    return Err(invalid("circular array center lies outside the board coordinate range"));
                }
                let board_center = Point { x_nm: bx as i64, y_nm: by as i64 };
                resolved_board_center = Some(board_center);

                for footprint in &sources {
                    if footprint.x_nm == board_center.x_nm && footprint.y_nm == board_center.y_nm {
                        let label = footprint_label(project, footprint);
                        return Err(invalid(format!("Circular array center coincides with {label}.")));
                    }
                }

                for index in 1..count {
                    let (trig, angle_mdeg, rot_delta) = circular_step_angle(index, count, step_mdeg, clockwise);
                    let meta = SlotMeta::Circular { index, angle_mdeg };
                    let mut slot = Vec::with_capacity(sources.len());
                    for footprint in &sources {
                        let dx = (footprint.x_nm as i128) - (board_center.x_nm as i128);
                        let dy = (footprint.y_nm as i128) - (board_center.y_nm as i128);
                        let at = rotate_board_point(board_center, dx, dy, trig).ok_or_else(|| {
                            let label = footprint_label(project, footprint);
                            invalid(format!("Copy of {label} at {} would land outside the board coordinate range.", meta.describe()))
                        })?;
                        let rotation = if rotate_copies { (footprint.rotation + rot_delta) % 360 } else { footprint.rotation };
                        slot.push(CopyPlacement { source_footprint: footprint.id, at, rotation });
                    }
                    slot_metas.push(meta);
                    slots.push(slot);
                }
            }
        }

        let selection = BoardSelection { footprints: source_ids.iter().map(|id| format!("footprint-{id}")).collect(), ..Default::default() };
        let fragment = BoardFragment::capture(project, &selection, false)?;
        let (next, placed) = fragment.place_footprint_copies(project, self.next_object_id()?, &slots)?;

        // Check every placed copy against any closed Board Outline on the destination board,
        // computing the outline and footprint net index once for the whole batch.
        let next_view = next.board_view(target).ok_or_else(|| invalid("board unavailable"))?;
        let copy_ids: Vec<String> = placed.iter().map(|copy| format!("footprint-{}", copy.footprint)).collect();
        if let Some((copy_index, reason)) = next_view.first_leaving_board_outline(&copy_ids) {
            let copy = &placed[copy_index];
            let meta = slot_metas[copy_index / sources.len()];
            let label = by_id
                .get(&copy.source_footprint)
                .map(|f| footprint_label(project, f))
                .unwrap_or_else(|| format!("footprint-{}", copy.source_footprint));
            return Err(invalid(format!("Copy of {label} at {} {reason}.", meta.describe())));
        }

        let next = crate::clipboard::validate_candidate(next)?;
        let prepared = self.prepare_change(next)?;
        let added_ids: BTreeSet<String> = placed.iter().map(|copy| format!("footprint-{}", copy.footprint)).collect();
        let courtyards = prepared.snapshot.board_view(target).map(|view| view.courtyard_overlaps_involving(&added_ids)).unwrap_or_default();

        let mut report = build_report(frame, origin_at, spec, resolved_board_center, &source_ids, &slot_metas, &placed);
        report["schematic_additions"] = schematic_additions(project, &prepared.snapshot);
        Ok((prepared, report, courtyards))
    }

    /// Execute `pcb.place_footprint_array`, returning either the dry-run preview without editing
    /// or the applied result (with or without full project inspection).
    pub(crate) fn place_footprint_array_reply(
        &mut self,
        params: &Value,
        inspect: Option<&mut dyn FnMut(&Self) -> Value>,
    ) -> Result<Value, CommandError> {
        let (prepared, report, courtyards) = self.plan_footprint_array(params)?;
        if is_dry_run(params) {
            return Ok(json!({
                "revision": self.revision,
                "dry_run": true,
                "placement": report,
                "courtyard_overlaps": courtyards.report(),
            }));
        }
        self.publish(prepared);
        self.report_committed(PLACE_FOOTPRINT_ARRAY, params);
        let mut reply = match inspect {
            Some(inspect) => inspect(self),
            None => json!({"revision": self.revision}),
        };
        reply["placement"] = report;
        reply["courtyard_overlaps"] = courtyards.report();
        Ok(reply)
    }

    /// Apply `pcb.place_footprint_array` without building a response payload.
    pub(crate) fn place_footprint_array(&mut self, params: &Value) -> Result<(), CommandError> {
        let (prepared, _, _) = self.plan_footprint_array(params)?;
        if !is_dry_run(params) {
            self.publish(prepared);
        }
        Ok(())
    }
}

/// Board clipboard circuits append to existing sheets without reordering them. Use the
/// prepared sheet's inspection records so wire paths resolve against the new symbols.
fn schematic_additions(before: &Project, after: &Project) -> Value {
    let mut additions = Vec::new();
    for (index, (old, new)) in before.sheets.iter().zip(after.sheets.iter()).enumerate() {
        debug_assert_eq!(old.sheet_id, new.sheet_id);
        if old.symbols.len() == new.symbols.len() {
            continue;
        }
        let sheet = Project { sheet_index: index, ..after.clone() };
        let symbols = new.symbols[old.symbols.len()..].iter().map(|symbol| sheet.inspect_symbol(symbol));
        let wires = new.wires[old.wires.len()..].iter().map(|wire| sheet.inspect_wire(wire));
        let junctions = sheet.junctions().filter(|(id, _)| !old.junctions.contains_key(id)).map(|(id, at)| sheet.inspect_junction(id, at));
        let labels = new.net_labels[old.net_labels.len()..].iter().map(crate::net_labels::Label::inspect);
        additions.push(json!({
            "sheet": new.sheet_id,
            "symbols": symbols.collect::<Vec<_>>(),
            "wires": wires.collect::<Vec<_>>(),
            "junctions": junctions.collect::<Vec<_>>(),
            "net_labels": labels.collect::<Vec<_>>(),
        }));
    }
    Value::Array(additions)
}

fn build_report(
    frame: CoordinateFrame,
    origin_at: Point,
    spec: ArraySpec,
    board_center: Option<Point>,
    source_ids: &[u64],
    slot_metas: &[SlotMeta],
    placed: &[PlacedCopy],
) -> Value {
    let per_slot = source_ids.len().max(1);
    let copies: Vec<Value> = placed
        .iter()
        .enumerate()
        .map(|(index, copy)| {
            let meta = slot_metas[index / per_slot];
            let side = if copy.bottom { "back" } else { "front" };
            let mut item = json!({
                "footprint": format!("footprint-{}", copy.footprint),
                "component": format!("component-{}", copy.component),
                "reference": copy.reference,
                "source_footprint": format!("footprint-{}", copy.source_footprint),
                "x_nm": copy.at.x_nm,
                "y_nm": copy.at.y_nm,
                "rotation": copy.rotation,
                "side": side,
            });
            match meta {
                SlotMeta::Grid { row, column } => {
                    item["row"] = json!(row);
                    item["column"] = json!(column);
                }
                SlotMeta::Circular { index, angle_mdeg } => {
                    item["index"] = json!(index);
                    item["angle_mdeg"] = json!(angle_mdeg);
                }
            }
            item
        })
        .collect();

    let source_list: Vec<String> = source_ids.iter().map(|id| format!("footprint-{id}")).collect();
    match spec {
        ArraySpec::Grid { rows, columns, row_pitch_nm, column_pitch_nm, anchor } => json!({
            "kind": ArrayKind::Grid.as_str(),
            "coordinate_frame": frame.as_str(),
            "origin": {"x_nm": origin_at.x_nm, "y_nm": origin_at.y_nm},
            "anchor": anchor.as_str(),
            "rows": rows,
            "columns": columns,
            "row_pitch_nm": row_pitch_nm,
            "column_pitch_nm": column_pitch_nm,
            "source_footprints": source_list,
            "added_count": copies.len(),
            "footprints": copies,
        }),
        ArraySpec::Circular { count, step_mdeg, clockwise, rotate_copies, .. } => {
            let center = board_center.unwrap_or(Point { x_nm: 0, y_nm: 0 });
            let mut report = json!({
                "kind": ArrayKind::Circular.as_str(),
                "coordinate_frame": frame.as_str(),
                "origin": {"x_nm": origin_at.x_nm, "y_nm": origin_at.y_nm},
                "center": {"x_nm": center.x_nm, "y_nm": center.y_nm},
                "count": count,
                "clockwise": clockwise,
                "rotate_copies": rotate_copies,
                "source_footprints": source_list,
                "added_count": copies.len(),
                "footprints": copies,
            });
            if let Some(step) = step_mdeg {
                report["step_mdeg"] = json!(step);
            }
            report
        }
    }
}

#[cfg(test)]
mod tests;
