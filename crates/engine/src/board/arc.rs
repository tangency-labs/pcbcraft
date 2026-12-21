//! Exact authored circular copper arcs. Geometry that reads copper uses the same circular
//! contour, or refuses the board; an arc is never replaced by its endpoint chord.
use super::{setup::LayerPurpose, view::BoardView};
use crate::{CommandError, Project, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

pub mod geometry;

/// Replace the addressed board's exact arc records without running conductive validation.
pub const SET_ARCS: &str = "pcb.set_arc_tracks";
/// Translate, quarter-turn rotate, or mirror addressed circular arcs in exact integer nanometres.
pub const TRANSFORM_ARCS: &str = "pcb.transform_arc_tracks";
/// Storage bound independent of the straight-segment budget.
pub const MAX_ARCS: usize = 4096;
/// Shared refusal text for consumers without a circular copper contour.
pub const UNSUPPORTED: &str = "this operation does not support boards with circular tracks yet; \
     remove the circular tracks or replace them with straight ones first";

/// Whether `command` must be refused on a board that holds circular tracks.
///
/// This list is an exception list: a command that is not named here runs on arc boards. So when
/// you add a command, or give one a new check, judge it. It may stay off the list when it
/// neither reads nor changes copper, or when every copper check it relies on sees
/// [`BoardView::arc_tracks`]. Add it here when a check would pass over the arcs in silence,
/// because then it could accept a short or a lost connection. A command that supports arcs
/// except for one option refuses that option in its own handler instead, as `pcb.move_items`
/// does for `preserve_contacts`.
///
/// Why each entry is here:
/// - merging tracks looks for other copper at a joint among vias and pads only;
/// - unrouting and the voltage-drop context walk pads, straight tracks and vias only;
/// - a board cannot hold teardrops and circular tracks together.
pub(crate) fn lacks_support(command: &str) -> bool {
    use super::{power, teardrop, track};
    matches!(command, track::MERGE_TRACKS | track::UNROUTE_CONNECTION | track::UNROUTE_PART | power::VOLTAGE_DROP_CONTEXT | teardrop::EDIT_TEARDROPS)
}

/// Direction from start to end in board coordinates (X right, Y down).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Clockwise,
    Counterclockwise,
}

impl Direction {
    /// Reverse sweep direction for a reflection across a horizontal or vertical axis.
    pub const fn flipped(self) -> Self {
        match self {
            Self::Clockwise => Self::Counterclockwise,
            Self::Counterclockwise => Self::Clockwise,
        }
    }
}

impl<'de> Deserialize<'de> for Direction {
    /// Accept only the published string variants, not externally tagged maps.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "clockwise" => Ok(Self::Clockwise),
            "counterclockwise" => Ok(Self::Counterclockwise),
            value => Err(serde::de::Error::unknown_variant(value, &["clockwise", "counterclockwise"])),
        }
    }
}

/// A circular centerline with round ends and constant width. The circle's squared radius is
/// derived from `center` and `start`, never a second authored length. Equal endpoints are
/// refused: neither zero sweep nor full circles have an implicit interpretation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArcTrack {
    pub id: Uuid,
    pub layer: Uuid,
    pub width_nm: i64,
    pub center: Point,
    pub start: Point,
    pub end: Point,
    pub direction: Direction,
}
impl ArcTrack {
    /// The swept centerline length (radius times sweep), rounded to the nanometre; `None`
    /// when the arc's geometry does not resolve.
    pub fn length_nm(&self) -> Option<i64> {
        geometry::ArcGeometry::from_track(self).ok().map(|arc| (arc.radius() * arc.sweep()).round() as i64)
    }

    /// Exact squared radius in nm²; out-of-range center/start coordinates return an error.
    pub fn radius_squared_nm2(&self) -> Result<i128, String> {
        if !crate::wire::valid_point(&self.center) || !crate::wire::valid_point(&self.start) {
            return Err("arc coordinates are out of range".into());
        }
        Ok(squared_distance(self.center, self.start))
    }
    /// Reject invalid identities, dimensions, coordinates and sweeps. The end must lie within
    /// one nanometre of the start's circle. An integer inequality compares the exact radicals,
    /// including the inclusive boundary, without rounded radii or platform trigonometry.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_nil()
            || self.layer.is_nil()
            || !(super::track::MIN_WIDTH_NM..=super::track::MAX_WIDTH_NM).contains(&self.width_nm)
            || [self.center, self.start, self.end].iter().any(|p| !crate::wire::valid_point(p))
        {
            return Err("an arc needs non-nil identities, bounded points and a supported track width".into());
        }
        validate_arc_geometry(self.center, self.start, self.end)
    }

    /// Shift `center`, `start` and `end` by exact integer nanometres, preserving radius and sweep.
    pub fn translated(&self, dx_nm: i64, dy_nm: i64) -> Result<Self, CommandError> {
        let next = Self {
            center: shift_point(self.center, dx_nm, dy_nm)?,
            start: shift_point(self.start, dx_nm, dy_nm)?,
            end: shift_point(self.end, dx_nm, dy_nm)?,
            ..self.clone()
        };
        next.validate().map_err(CommandError::InvalidParams)?;
        Ok(next)
    }

    /// Rotate `center`, `start` and `end` by counterclockwise quarter turns about `anchor`.
    /// Quarter-turn rotations are orientation-preserving integer isometries: endpoints stay on the
    /// exact integer circle (0 nm error) and sweep direction is unchanged.
    pub fn rotated_quarter_turns(&self, anchor: Point, turns: u8) -> Result<Self, CommandError> {
        let next = Self {
            center: rotate_point_about(self.center, anchor, turns)?,
            start: rotate_point_about(self.start, anchor, turns)?,
            end: rotate_point_about(self.end, anchor, turns)?,
            ..self.clone()
        };
        next.validate().map_err(CommandError::InvalidParams)?;
        Ok(next)
    }

    /// Reflect `center`, `start` and `end` across `anchor` along `axis` and flip sweep direction.
    /// Axis-aligned reflections are exact integer isometries (0 nm error) that reverse handedness,
    /// turning clockwise arcs counterclockwise and vice versa.
    pub fn mirrored(&self, anchor: Point, axis: crate::schematic::MirrorAxis) -> Result<Self, CommandError> {
        let next = Self {
            center: mirror_point_about(self.center, anchor, axis)?,
            start: mirror_point_about(self.start, anchor, axis)?,
            end: mirror_point_about(self.end, anchor, axis)?,
            direction: self.direction.flipped(),
            ..self.clone()
        };
        next.validate().map_err(CommandError::InvalidParams)?;
        Ok(next)
    }

    /// Apply optional reflection across `anchor`, counterclockwise quarter-turn rotation about
    /// `anchor`, and translation by `(dx_nm, dy_nm)` as one composed integer isometry, checking
    /// native coordinate bounds only on the final points.
    pub(crate) fn apply_transform(
        &self,
        anchor: Point,
        mirror: Option<crate::schematic::MirrorAxis>,
        turns: u8,
        dx_nm: i64,
        dy_nm: i64,
    ) -> Result<Self, CommandError> {
        let next = Self {
            center: transform_point(self.center, anchor, mirror, turns, dx_nm, dy_nm)?,
            start: transform_point(self.start, anchor, mirror, turns, dx_nm, dy_nm)?,
            end: transform_point(self.end, anchor, mirror, turns, dx_nm, dy_nm)?,
            direction: if mirror.is_some() { self.direction.flipped() } else { self.direction },
            ..self.clone()
        };
        next.validate().map_err(CommandError::InvalidParams)?;
        Ok(next)
    }

    /// Apply the shared clipboard quarter-turn rotation and translation from `anchor` to `at`.
    /// The anchor, destination, source points and placed points must be within native coordinate bounds.
    pub fn transformed(&self, anchor: Point, at: Point, turns: u8) -> Result<Self, CommandError> {
        if ![anchor, at, self.center, self.start, self.end].iter().all(crate::wire::valid_point) {
            return Err(CommandError::InvalidParams("paste exceeds coordinate bounds".into()));
        }
        let next = Self {
            center: crate::clipboard::transformed(self.center, anchor, at, turns)?,
            start: crate::clipboard::transformed(self.start, anchor, at, turns)?,
            end: crate::clipboard::transformed(self.end, anchor, at, turns)?,
            ..self.clone()
        };
        next.validate().map_err(CommandError::InvalidParams)?;
        Ok(next)
    }
}
/// Compose optional reflection across `anchor`, counterclockwise quarter-turn rotation about
/// `anchor`, and translation on unchecked `i128` coordinates, validating only the final point.
fn transform_point(
    point: Point,
    anchor: Point,
    mirror: Option<crate::schematic::MirrorAxis>,
    turns: u8,
    dx_nm: i64,
    dy_nm: i64,
) -> Result<Point, CommandError> {
    let dx = i128::from(point.x_nm) - i128::from(anchor.x_nm);
    let dy = i128::from(point.y_nm) - i128::from(anchor.y_nm);
    let (mx, my) = match mirror {
        None => (dx, dy),
        Some(crate::schematic::MirrorAxis::Horizontal) => (-dx, dy),
        Some(crate::schematic::MirrorAxis::Vertical) => (dx, -dy),
    };
    let (rx, ry) = match turns % 4 {
        0 => (mx, my),
        1 => (my, -mx),
        2 => (-mx, -my),
        _ => (-my, mx),
    };
    let bounds = || CommandError::InvalidParams("arc transform exceeds coordinate bounds".into());
    let x_nm = i64::try_from(i128::from(anchor.x_nm) + rx + i128::from(dx_nm)).map_err(|_| bounds())?;
    let y_nm = i64::try_from(i128::from(anchor.y_nm) + ry + i128::from(dy_nm)).map_err(|_| bounds())?;
    let next = Point { x_nm, y_nm };
    if !crate::wire::valid_point(&next) {
        return Err(bounds());
    }
    Ok(next)
}
/// Shift one integer point within native coordinate bounds.
fn shift_point(point: Point, dx_nm: i64, dy_nm: i64) -> Result<Point, CommandError> {
    let x_nm = point.x_nm.checked_add(dx_nm).ok_or_else(|| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let y_nm = point.y_nm.checked_add(dy_nm).ok_or_else(|| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let next = Point { x_nm, y_nm };
    if !crate::wire::valid_point(&next) {
        return Err(CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()));
    }
    Ok(next)
}
/// Rotate one integer point about `anchor` by `turns` counterclockwise quarter turns.
fn rotate_point_about(point: Point, anchor: Point, turns: u8) -> Result<Point, CommandError> {
    let dx = i128::from(point.x_nm) - i128::from(anchor.x_nm);
    let dy = i128::from(point.y_nm) - i128::from(anchor.y_nm);
    let (rx, ry) = match turns % 4 {
        0 => (dx, dy),
        1 => (dy, -dx),
        2 => (-dx, -dy),
        _ => (-dy, dx),
    };
    let x_nm =
        i64::try_from(i128::from(anchor.x_nm) + rx).map_err(|_| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let y_nm =
        i64::try_from(i128::from(anchor.y_nm) + ry).map_err(|_| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let next = Point { x_nm, y_nm };
    if !crate::wire::valid_point(&next) {
        return Err(CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()));
    }
    Ok(next)
}
/// Reflect one integer point across `anchor` along a horizontal or vertical axis.
fn mirror_point_about(point: Point, anchor: Point, axis: crate::schematic::MirrorAxis) -> Result<Point, CommandError> {
    let dx = i128::from(point.x_nm) - i128::from(anchor.x_nm);
    let dy = i128::from(point.y_nm) - i128::from(anchor.y_nm);
    let (mx, my) = match axis {
        crate::schematic::MirrorAxis::Horizontal => (-dx, dy),
        crate::schematic::MirrorAxis::Vertical => (dx, -dy),
    };
    let x_nm =
        i64::try_from(i128::from(anchor.x_nm) + mx).map_err(|_| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let y_nm =
        i64::try_from(i128::from(anchor.y_nm) + my).map_err(|_| CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()))?;
    let next = Point { x_nm, y_nm };
    if !crate::wire::valid_point(&next) {
        return Err(CommandError::InvalidParams("arc transform exceeds coordinate bounds".into()));
    }
    Ok(next)
}
/// Validate circular arc endpoints and center against the shared 1 nm circle contract.
/// This is an allowance for quantizing one authored endpoint, not a tolerance for detecting
/// contact between separate edges. Rejects invalid coordinates, endpoints and sweeps.
pub(crate) fn validate_arc_geometry(center: Point, start: Point, end: Point) -> Result<(), String> {
    if [center, start, end].iter().any(|p| !crate::wire::valid_point(p)) {
        return Err("arc coordinates are out of range".into());
    }
    if center == start || center == end || start == end {
        return Err("an arc needs a nonzero radius and distinct ends; full circles are unsupported".into());
    }
    let (a, b) = (squared_distance(center, start), squared_distance(center, end));
    let (large, small) = (a.max(b), a.min(b));
    let delta = large - small;
    // Bounded coordinates are below ±1 m: the squared inequality fits i128.
    if delta > 1 && (delta - 1) * (delta - 1) > 4 * small {
        return Err("arc endpoint is more than 1 nm off its circle".into());
    }
    // Distinct ends on the same radial ray still have zero angular sweep.
    let (sx, sy) = (start.x_nm as i128 - center.x_nm as i128, start.y_nm as i128 - center.y_nm as i128);
    let (ex, ey) = (end.x_nm as i128 - center.x_nm as i128, end.y_nm as i128 - center.y_nm as i128);
    if sx * ey == sy * ex && sx * ex + sy * ey > 0 {
        return Err("an arc needs a nonzero angular sweep".into());
    }
    Ok(())
}
/// Squared distance after coordinate validation; the ±1 m bounds fit i128.
pub(super) fn squared_distance(a: Point, b: Point) -> i128 {
    let (x, y) = (a.x_nm as i128 - b.x_nm as i128, a.y_nm as i128 - b.y_nm as i128);
    x * x + y * y
}
/// Validate the complete arc list against the addressed board, including cross-copper IDs.
pub(crate) fn validate(project: &Project, arcs: &[ArcTrack]) -> Result<(), String> {
    if arcs.len() > MAX_ARCS {
        return Err(format!("a board can hold at most {MAX_ARCS} circular arcs"));
    }
    if arcs.is_empty() {
        return Ok(());
    }
    let mut ids: BTreeSet<_> = project.board.tracks.iter().map(|t| t.id).chain(project.board.vias.iter().map(|v| v.id)).collect();
    for arc in arcs {
        validate_row(project, arc, &mut ids)?;
    }
    Ok(())
}

/// Validate one arc against the already collected cross-copper identities.
pub(crate) fn validate_row(project: &Project, arc: &ArcTrack, ids: &mut BTreeSet<Uuid>) -> Result<(), String> {
    arc.validate()?;
    if !ids.insert(arc.id) {
        return Err("duplicate arc, track or via identity".into());
    }
    if !project.board.setup.as_ref().is_some_and(|s| s.layers().iter().any(|l| l.id == arc.layer && l.purpose == LayerPurpose::Copper)) {
        return Err("arcs need a copper layer of their board setup".into());
    }
    Ok(())
}
impl<'a> BoardView<'a> {
    /// Exact authored arc records in UUID order, with no tessellation or inferred net membership.
    pub fn arc_tracks(self) -> &'a [ArcTrack] {
        &self.project().board.arcs
    }
    /// Refuse incomplete conductive results rather than silently omitting curved copper.
    pub fn require_linear_copper(self) -> Result<(), String> {
        self.require_no_arcs()?;
        self.require_no_teardrops()
    }
    /// Refuse circular copper when building a projection of the underlying straight objects.
    pub(super) fn require_no_arcs(self) -> Result<(), String> {
        if self.arc_tracks().is_empty() { Ok(()) } else { Err(UNSUPPORTED.into()) }
    }
    /// Refuse incomplete conductive results while teardrop intents are present.
    pub fn require_no_teardrops(self) -> Result<(), String> {
        if self.teardrops().is_empty() { Ok(()) } else { Err(super::teardrop::UNSUPPORTED.into()) }
    }
    /// Refuse `operation` on a board with blind or buried vias, where it only knows through vias.
    /// The message names the first such via.
    pub fn require_through_vias(self, operation: &str) -> Result<(), String> {
        super::via_span::require_through(self.vias(), operation)
    }
}
impl Session {
    /// Replace exact records atomically after catalog, board and revision checks. A dry run
    /// returns the full before/after list without editing history; equal lists are a no-op.
    /// This storage operation makes no connectivity, clearance or manufacturing claim.
    pub(crate) fn set_arc_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(SET_ARCS, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let mut arcs = parse_records(&params["arcs"]).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        validate(project, &arcs).map_err(CommandError::InvalidParams)?;
        if !arcs.is_empty() && !project.board.teardrops.is_empty() {
            return Err(CommandError::Unavailable(super::teardrop::UNSUPPORTED.into()));
        }
        arcs.sort_by_key(|a| a.id);
        let before = &project.board.arcs;
        let changed = before != &arcs;
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let diff =
            json!({"board":target.board,"before":before,"after":arcs,"changed":changed,"dry_run":dry_run,"geometry_supported":arcs.is_empty()});
        if changed && !dry_run {
            let mut next = project.clone();
            Arc::make_mut(&mut next.board).arcs = arcs;
            self.change(next)?;
        }
        Ok(json!({"revision":self.revision(),"arc_tracks":diff}))
    }

    /// Translate, quarter-turn rotate, or mirror addressed circular arcs atomically in exact
    /// integer nanometres. Applies optional reflection across `anchor`, then counterclockwise
    /// quarter-turn rotation about `anchor`, then translation by `(dx_nm, dy_nm)`. Refuses
    /// transforms that short distinct nets; `dry_run` reports the full diff without editing history.
    pub(crate) fn transform_arc_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.validate_project_command(TRANSFORM_ARCS, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        if !project.board.teardrops.is_empty() {
            return Err(CommandError::Unavailable(super::teardrop::UNSUPPORTED.into()));
        }
        let ids: Vec<Uuid> = serde_json::from_value(params["arcs"].clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        let selected: BTreeSet<Uuid> = ids.into_iter().collect();
        let existing: BTreeSet<Uuid> = project.board.arcs.iter().map(|a| a.id).collect();
        if selected.iter().any(|id| !existing.contains(id)) {
            return Err(CommandError::NotFound("unknown circular arc".into()));
        }
        let anchor: Point = match params.get("anchor") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?,
            None => Point { x_nm: 0, y_nm: 0 },
        };
        let dx_nm = params.get("dx_nm").and_then(Value::as_i64).unwrap_or(0);
        let dy_nm = params.get("dy_nm").and_then(Value::as_i64).unwrap_or(0);
        let turns = (params.get("rotation").and_then(Value::as_u64).unwrap_or(0) / 90) as u8;
        let mirror = params.get("mirror").and_then(Value::as_str).and_then(crate::schematic::MirrorAxis::parse);
        let mut arcs = project.board.arcs.clone();
        let mut changed_arcs = BTreeSet::new();
        for arc in &mut arcs {
            if selected.contains(&arc.id) {
                let updated = arc.apply_transform(anchor, mirror, turns, dx_nm, dy_nm)?;
                if updated != *arc {
                    changed_arcs.insert(arc.id);
                }
                *arc = updated;
            }
        }
        validate(project, &arcs).map_err(CommandError::InvalidParams)?;
        arcs.sort_by_key(|a| a.id);
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).arcs = arcs.clone();
        if let Some(join) = super::track::short_for_copper_edit(&next, &selected, &BTreeSet::new()).map_err(CommandError::InvalidParams)? {
            return Err(join.refuse(|a, b| format!("This arc transform would connect nets {a} and {b}."), &Default::default()));
        }
        let before = &project.board.arcs;
        let changed = before != &arcs;
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let diff =
            json!({"board":target.board,"before":before,"after":arcs,"changed":changed,"dry_run":dry_run,"geometry_supported":arcs.is_empty()});
        if changed {
            let next = crate::clipboard::validate_candidate(next)?;
            if super::track::has_placed_net_ties(&next) {
                let view = next.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                let geometry = super::clearance::BoardGeometry::try_with_arcs(view).map_err(CommandError::InvalidParams)?;
                super::track::validate_tie_contacts(project, target, &geometry, &changed_arcs, &BTreeSet::new())?;
            }
            let prepared = self.prepare_change(next)?;
            if !dry_run {
                self.publish(prepared);
            }
        }
        Ok(json!({"revision":self.revision(),"arc_tracks":diff}))
    }
}

/// Parse one lowercase hyphenated non-nil arc UUID so runtime checks match the published schema.
pub(crate) fn parse_canonical_id(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text).ok().filter(|id| !id.is_nil() && id.hyphenated().to_string() == text)
}

/// Derived fields that board inspection adds to each arc row (#925). Records copied from the
/// inspection may carry them back; replacement ignores them and stores the exact record.
pub const INSPECTION_ONLY_FIELDS: [&str; 5] = ["net", "net_id", "net_status", "connected_to_pad", "geometry_error"];

/// Parse a complete arc list after dropping [`INSPECTION_ONLY_FIELDS`] from each record object.
/// Every other unknown field, explicit null or malformed record is still refused.
pub(crate) fn parse_records(value: &Value) -> Result<Vec<ArcTrack>, serde_json::Error> {
    let mut value = value.clone();
    if let Some(records) = value.as_array_mut() {
        for record in records.iter_mut().filter_map(Value::as_object_mut) {
            for field in INSPECTION_ONLY_FIELDS {
                record.remove(field);
            }
        }
    }
    serde_json::from_value(value)
}

/// Catalog vocabulary for full-list record replacement; an empty list removes all arcs.
/// Inspection-only fields are listed as accepted and ignored, with no constraint of their own.
pub(crate) fn schema() -> Value {
    let mut schema = json!({"type":"array","maxItems":MAX_ARCS,
        "description":"Integer nanometre fields require JSON integer tokens; fractional, exponent and negative-zero spellings are refused even where JSON Schema type:integer permits their mathematical value.",
        "items":{"type":"object","additionalProperties":false,
        "required":["id","layer","width_nm","center","start","end","direction"],
        "properties":{"id":{"type":"string","format":"uuid"},"layer":{"type":"string","format":"uuid"},
            "width_nm":{"type":"integer","minimum":super::track::MIN_WIDTH_NM,"maximum":super::track::MAX_WIDTH_NM},
            "center":crate::point_schema(),"start":crate::point_schema(),"end":crate::point_schema(),
            "direction":{"type":"string","enum":["clockwise","counterclockwise"]}}}});
    for field in INSPECTION_ONLY_FIELDS {
        schema["items"]["properties"][field] = json!({"description":"Board inspection output; ignored."});
    }
    schema
}

#[cfg(test)]
mod tests;
