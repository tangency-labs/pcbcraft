//! Arrange footprints at even angles around a point.
//!
//! [`ARRANGE_ON_CIRCLE`] puts the chosen footprints on a circle, by a set step or spread evenly
//! over the whole turn, and can turn each one to face the centre or away from it. Angles count
//! from the positive X axis, counterclockwise as seen on the front, like footprint rotations.
//! Positions round to the nearest nanometre and rotations to the nearest whole degree, each from
//! the exact angle, so rounding never adds up around the circle.
use super::{PlannedMove, require_unlocked_placements};
use crate::{
    CommandError, Project, Session,
    authoring::ball_grid::natural_cmp,
    schematic::{MAX_CENTER_NM, Point, wiring::parse_id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Arrange footprints on a circle in one undo step.
pub const ARRANGE_ON_CIRCLE: &str = "pcb.arrange_on_circle";
/// Most footprints one request arranges, which bounds its reply.
pub const MAX_FOOTPRINTS: usize = 512;
/// Largest radius that can still reach a valid placement.
pub const MAX_RADIUS_NM: i64 = 2 * MAX_CENTER_NM;
/// A full turn in thousandths of a degree.
pub const TURN_MDEG: u32 = 360_000;

/// How each footprint is turned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Facing {
    /// Each footprint keeps its own rotation.
    #[default]
    Keep,
    /// The side that is up at rotation 0 points at the centre.
    Center,
    /// The side that is up at rotation 0 points away from the centre.
    Outward,
}

/// Which footprint takes the first place, and which follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// As listed in the request.
    #[default]
    Given,
    /// By reference, with numbers in numeric order.
    Reference,
    /// As they already lie around the centre, so that parts cross each other least.
    Current,
}

/// One place on the circle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The native footprint number.
    pub footprint: u64,
    pub at: Point,
    /// Where on the circle, in thousandths of a degree.
    pub angle_mdeg: u32,
    /// Whole degrees, as footprints store them.
    pub rotation: u16,
}

/// Accept a number of thousandths of a degree from `least` up to less than a full turn.
pub(crate) fn validate_angle(value: &Value, least: u64) -> Result<(), &'static str> {
    const _: () = assert!(TURN_MDEG == 360_000);
    match value.as_u64() {
        Some(angle) if (least..u64::from(TURN_MDEG)).contains(&angle) => Ok(()),
        _ if least == 0 => Err("must be a whole number of thousandths of a degree from 0 to 359999"),
        _ => Err("must be a whole number of thousandths of a degree from 1 to 359999"),
    }
}

/// Describe an angle for command clients.
pub(crate) fn angle_schema(least: u64) -> Value {
    json!({"type":"integer","minimum":least,"maximum":TURN_MDEG - 1})
}

/// Describe the radius for command clients.
pub(crate) fn radius_schema() -> Value {
    json!({"type":"integer","minimum":1,"maximum":MAX_RADIUS_NM})
}

/// Accept a positive radius of at most [`MAX_RADIUS_NM`].
pub(crate) fn validate_radius(value: &Value) -> Result<(), &'static str> {
    if value.as_i64().is_some_and(|radius| (1..=MAX_RADIUS_NM).contains(&radius)) {
        Ok(())
    } else {
        Err("must be a positive whole number of nanometers within the maximum placement span")
    }
}

/// The angle of `point` seen from `center` in degrees, counterclockwise from the positive X axis
/// with board Y pointing down. The centre itself counts as 0.
fn angle_of(center: Point, point: Point) -> f64 {
    let (x, y) = ((point.x_nm - center.x_nm) as f64, (center.y_nm - point.y_nm) as f64);
    if x == 0.0 && y == 0.0 { 0.0 } else { y.atan2(x).to_degrees().rem_euclid(360.0) }
}

/// `degrees` as a stored whole-degree rotation.
fn whole_rotation(degrees: f64) -> u16 {
    (degrees.round().rem_euclid(360.0)) as u16
}

impl Project {
    /// Where [`ARRANGE_ON_CIRCLE`] would put the footprints of `params`, in their order around
    /// the circle. Refuses an unknown footprint, fewer than two or more than
    /// [`MAX_FOOTPRINTS`], a step that runs past a full turn and a place off the board's range.
    pub fn circle_spots(&self, params: &Value) -> Result<Vec<Spot>, CommandError> {
        let invalid = |message: &str| CommandError::InvalidParams(message.to_owned());
        let choice = |name: &str| params.get(name).cloned();
        let ids: Vec<u64> = params["footprints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| id.as_str().and_then(|id| parse_id(id, "footprint-")))
            .collect::<Option<_>>()
            .ok_or_else(|| invalid("footprints must be footprint IDs"))?;
        if !(2..=MAX_FOOTPRINTS).contains(&ids.len()) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(invalid("choose 2 to 512 different footprints"));
        }
        let center: Point = serde_json::from_value(params["center"].clone()).map_err(|_| invalid("invalid center"))?;
        let radius =
            params["radius_nm"].as_i64().filter(|radius| (1..=MAX_RADIUS_NM).contains(radius)).ok_or_else(|| invalid("invalid radius_nm"))?;
        let start = params.get("start_mdeg").and_then(Value::as_u64).unwrap_or(0) as f64;
        let turn = f64::from(TURN_MDEG);
        let step = match params.get("step_mdeg").and_then(Value::as_u64) {
            Some(step) if step.saturating_mul(ids.len() as u64 - 1) >= u64::from(TURN_MDEG) => {
                return Err(invalid("the step takes the footprints past a full turn; use a smaller step or an even spread"));
            }
            Some(step) => step as f64,
            None => turn / ids.len() as f64,
        };
        let direction = if params["clockwise"].as_bool() == Some(true) { -1.0 } else { 1.0 };
        let facing: Facing = choice("facing").map_or(Ok(Facing::default()), serde_json::from_value).map_err(|_| invalid("invalid facing"))?;
        let order: Order = choice("order").map_or(Ok(Order::default()), serde_json::from_value).map_err(|_| invalid("invalid order"))?;
        let extra = params.get("rotation").and_then(Value::as_u64).unwrap_or(0) as f64;

        let mut placed = ids
            .iter()
            .map(|id| self.board.placement(*id).ok_or_else(|| CommandError::NotFound(format!("unknown footprint footprint-{id}"))))
            .collect::<Result<Vec<_>, _>>()?;
        match order {
            Order::Given => {}
            Order::Reference => {
                placed.sort_by(|a, b| natural_cmp(a.reference_on(self).unwrap_or_default(), b.reference_on(self).unwrap_or_default()));
            }
            Order::Current => {
                // Count from the middle of the gap between the last place and the first, so a part
                // just short of the first place still comes first and an arrangement already made
                // keeps its order.
                let gap = turn - step * (ids.len() - 1) as f64;
                let along = |at: Point| (direction * (angle_of(center, at) - start / 1000.0) + gap / 2000.0).rem_euclid(360.0);
                placed.sort_by(|a, b| {
                    let [a, b] = [a, b].map(|footprint| along(Point { x_nm: footprint.x_nm, y_nm: footprint.y_nm }));
                    a.total_cmp(&b)
                });
            }
        }
        placed
            .into_iter()
            .enumerate()
            .map(|(index, footprint)| {
                let angle_mdeg = (start + direction * step * index as f64).rem_euclid(turn);
                let (sin, cos) = (angle_mdeg / 1000.0).to_radians().sin_cos();
                let at = Point {
                    x_nm: center.x_nm.saturating_add((radius as f64 * cos).round() as i64),
                    y_nm: center.y_nm.saturating_sub((radius as f64 * sin).round() as i64),
                };
                if [at.x_nm, at.y_nm].iter().any(|n| !(-MAX_CENTER_NM..=MAX_CENTER_NM).contains(n)) {
                    return Err(invalid("the circle would put a footprint outside the coordinate range"));
                }
                let rotation = match facing {
                    Facing::Keep => footprint.rotation,
                    // A footprint at rotation 0 has its upper side at 90 degrees.
                    Facing::Center => whole_rotation(angle_mdeg / 1000.0 + 90.0 + extra),
                    Facing::Outward => whole_rotation(angle_mdeg / 1000.0 - 90.0 + extra),
                };
                Ok(Spot { footprint: footprint.id, at, angle_mdeg: angle_mdeg.round() as u32 % TURN_MDEG, rotation })
            })
            .collect()
    }
}

impl Session {
    /// Plan [`ARRANGE_ON_CIRCLE`] without publishing it, with the places for its reply. Parts tied
    /// by placement dimensions follow and track ends follow their pads, as for any footprint
    /// move. Refuses what [`Project::circle_spots`] refuses, a locked footprint, a turn that
    /// `facing: keep` would ignore and moved copper that would join two nets.
    pub(crate) fn arranged_on_circle(&self, params: &Value) -> Result<(PlannedMove, Value), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let keeps = matches!(params.get("facing").and_then(Value::as_str), None | Some("keep"));
        if keeps && params.get("rotation").is_some_and(|rotation| rotation.as_u64() != Some(0)) {
            return Err(CommandError::InvalidParams("rotation needs facing center or outward".into()));
        }
        let spots = project.circle_spots(params)?;
        let report = json!({"footprints": spots.iter().map(|spot| json!({
            "footprint":format!("footprint-{}", spot.footprint),"angle_mdeg":spot.angle_mdeg,
            "x_nm":spot.at.x_nm,"y_nm":spot.at.y_nm,"rotation":spot.rotation,
        })).collect::<Vec<_>>()});
        require_unlocked_placements(project, spots.iter().map(|spot| project.board.placement(spot.footprint)))?;
        let poses: BTreeMap<u64, &Spot> = spots.iter().map(|spot| (spot.footprint, spot)).collect();
        let mut next = project.clone();
        let mut moved = BTreeSet::new();
        for footprint in &mut Arc::make_mut(&mut next.board).footprints {
            let Some(spot) = poses.get(&footprint.id) else { continue };
            if (footprint.x_nm, footprint.y_nm, footprint.rotation) != (spot.at.x_nm, spot.at.y_nm, spot.rotation) {
                (footprint.x_nm, footprint.y_nm, footprint.rotation) = (spot.at.x_nm, spot.at.y_nm, spot.rotation);
                moved.insert(format!("footprint-{}", footprint.id));
            }
        }
        if moved.is_empty() {
            return Ok((PlannedMove::unchanged(project), report));
        }
        let fixed: BTreeSet<u64> = poses.keys().copied().collect();
        let followers = crate::board::relations::follow(project, &mut next, &fixed)?;
        moved.extend(followers.into_iter().map(|id| format!("footprint-{id}")));
        let dragged = crate::board::track::carry_copper(project, &mut next, &moved)?;
        Ok((PlannedMove { next: Some(next), moved, poses: fixed.into_iter().collect(), dragged }, report))
    }
}

#[cfg(test)]
mod tests;
