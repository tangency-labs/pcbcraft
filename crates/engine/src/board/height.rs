//! Read-only placement height checks. A class is an existing project part group, not a
//! copper net class. Areas select footprint origins, not body or courtyard intersections.
//! The caller supplies installed heights above the mounting surface; this does not infer
//! model dimensions from artwork or certify solid-to-solid clearance.

use super::{
    setup::Side,
    view::{BoardTarget, BoardView},
};
use crate::{CommandError, ParamKind, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// Read-only command comparing installed heights supplied by the caller.
pub const CHECK_HEIGHTS: &str = "pcb.check_heights";
pub(crate) const MAX_HEIGHTS: usize = 4096;

pub(crate) fn validate_heights(value: &Value) -> Result<(), &'static str> {
    let heights = value.as_object().filter(|map| map.len() <= MAX_HEIGHTS).ok_or("must map at most 4096 footprint IDs to heights")?;
    for (id, height) in heights {
        if id.len() > 30 || crate::schematic::wiring::parse_id(id, "footprint-").is_none() {
            return Err("must use footprint IDs as keys");
        }
        ParamKind::RuleLength.validate(height)?;
    }
    Ok(())
}

pub(crate) fn validate_area(value: &Value) -> Result<(), &'static str> {
    if !value.as_object().is_some_and(|map| map.len() == 2) || !value["min"].is_object() || !value["max"].is_object() {
        return Err("must contain min and max point objects");
    }
    ParamKind::Point.validate(&value["min"])?;
    ParamKind::Point.validate(&value["max"])
}

#[derive(Deserialize)]
struct Area {
    min: Point,
    max: Point,
}

#[derive(Deserialize)]
struct Request {
    max_nm: u64,
    group: Option<Uuid>,
    area: Option<Area>,
    side: Option<Side>,
}

impl Session {
    pub(crate) fn height_check(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let request = Request::deserialize(params).map_err(|err| CommandError::InvalidParams(err.to_string()))?;
        let heights = params["heights"].as_object().ok_or_else(|| CommandError::InvalidParams("expected installed heights".into()))?;
        if heights.keys().any(|id| view.placement(id).is_none()) {
            return Err(CommandError::NotFound("unknown footprint in heights".into()));
        }
        let rule = HeightRule { max_nm: request.max_nm, group: request.group, area: request.area.map(|a| (a.min, a.max)), side: request.side };
        let rows = view.check_height(rule, |_, id| heights.get(id).and_then(Value::as_u64)).map_err(CommandError::InvalidParams)?;
        Ok(json!({"revision":self.revision(),"height_check":{"board":target,"max_nm":rule.max_nm,"rows":rows}}))
    }
}

/// Maximum installed height in nanometers. Omitted selectors impose no restriction;
/// when combined, group, area and mounting side must all match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeightRule {
    pub max_nm: u64,
    pub group: Option<Uuid>,
    /// Inclusive minimum and maximum corners of a positive-area board rectangle.
    pub area: Option<(Point, Point)>,
    pub side: Option<Side>,
}

/// An unknown height is neither a violation nor a successful clearance check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    WithinLimit { height_nm: u64 },
    ExceedsLimit { height_nm: u64 },
    Unknown,
}

/// One matching placement, with its current board address and mounting surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HeightCheck {
    pub board: BoardTarget,
    pub footprint: String,
    pub origin: Point,
    pub side: Side,
    #[serde(flatten)]
    pub outcome: Outcome,
}

impl BoardView<'_> {
    /// Check one rule in placement order, resolving height only for matching placements.
    /// The resolver receives the board target and footprint ID, not a mutable designator.
    /// Return `None` for unavailable or unqualified data. Equality satisfies the limit.
    /// Repeat with the new view after edits; neither membership nor position is cached.
    pub fn check_height(self, rule: HeightRule, mut height_nm: impl FnMut(BoardTarget, &str) -> Option<u64>) -> Result<Vec<HeightCheck>, String> {
        let project = self.project();
        let board = project.board_view(self.target).ok_or("unknown height check board")?;
        if rule.group.is_some_and(|id| project.part_groups().get(id).is_none()) {
            return Err("unknown height rule part group".into());
        }
        if let Some((min, max)) = rule.area
            && (!crate::wire::valid_point(&min) || !crate::wire::valid_point(&max) || min.x_nm >= max.x_nm || min.y_nm >= max.y_nm)
        {
            return Err("invalid height rule rectangle".into());
        }
        let mut checks = Vec::new();
        for footprint in board.footprint_ids() {
            let placement = board.placement(&footprint).ok_or("unresolved height check placement")?;
            let side = if placement.bottom { Side::Back } else { Side::Front };
            let origin = Point { x_nm: placement.x_nm, y_nm: placement.y_nm };
            if rule.side.is_some_and(|required| required != side)
                || rule.area.is_some_and(|(min, max)| !(min.x_nm..=max.x_nm).contains(&origin.x_nm) || !(min.y_nm..=max.y_nm).contains(&origin.y_nm))
                || rule.group.is_some_and(|id| !project.part_group_memberships().groups_of(placement.component).contains(&id))
            {
                continue;
            }
            let outcome = match height_nm(board.target, &footprint) {
                None => Outcome::Unknown,
                Some(height_nm) if height_nm > rule.max_nm => Outcome::ExceedsLimit { height_nm },
                Some(height_nm) => Outcome::WithinLimit { height_nm },
            };
            checks.push(HeightCheck { board: board.target, footprint, origin, side, outcome });
        }
        Ok(checks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        SET_FOOTPRINT_TRANSFORM,
        board::track::tests::{routed_fixture, view},
        part_groups,
    };
    use serde_json::json;

    const LIMIT: HeightRule = HeightRule { max_nm: 2_000_000, group: None, area: None, side: None };

    #[test]
    fn command_requires_object_corners_for_height_area() {
        let mut session = routed_fixture();
        let valid = json!({"max_nm":1,"heights":{},"area":{"min":{"x_nm":0,"y_nm":0},"max":{"x_nm":1,"y_nm":1}}});
        session.execute(CHECK_HEIGHTS, &valid).unwrap();
        for (corner, point) in [("min", json!([0, 0])), ("max", json!([1, 1]))] {
            let mut bad = valid.clone();
            bad["area"][corner] = point;
            assert!(matches!(session.execute(CHECK_HEIGHTS, &bad), Err(CommandError::InvalidParams(_))));
            assert!(matches!(session.apply(CHECK_HEIGHTS, &bad), Err(CommandError::InvalidParams(_))));
        }
    }

    #[test]
    fn command_reports_known_and_unknown_heights_without_editing() {
        let mut session = routed_fixture();
        let before = session.inspect();
        let board = view(&session).target.board;
        let ids: Vec<_> = view(&session).footprint_ids().collect();
        let params = json!({"board":board,"max_nm":2_000_000,"heights":{(ids[0].clone()):2_000_000,(ids[1].clone()):2_000_001}});
        let report = session.execute(CHECK_HEIGHTS, &params).unwrap();
        let rows = report["height_check"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["outcome"], "within_limit");
        assert_eq!(rows[1]["outcome"], "exceeds_limit");
        assert_eq!(rows[1]["height_nm"], 2_000_001);
        assert_eq!(rows[2]["outcome"], "unknown");
        assert!(rows[2].get("height_nm").is_none());
        assert_eq!(session.apply(CHECK_HEIGHTS, &params).unwrap(), session.revision());
        let oversized: serde_json::Map<_, _> = (1..=MAX_HEIGHTS + 1).map(|n| (format!("footprint-{n}"), json!(0))).collect();
        for bad in [
            json!({"max_nm":0,"heights":oversized}),
            json!({"max_nm":0,"heights":{"footprint-1":-1}}),
            json!({"max_nm":0,"heights":{},"area":{"min":{"x_nm":0,"y_nm":0},"max":{"x_nm":0,"y_nm":1}}}),
        ] {
            assert!(matches!(session.execute(CHECK_HEIGHTS, &bad), Err(CommandError::InvalidParams(_))));
        }
        assert_eq!(session.inspect(), before);
    }

    #[test]
    fn distinguishes_equal_excess_and_missing_on_the_addressed_board() {
        let session = routed_fixture();
        let board = view(&session);
        let mut ids = board.footprint_ids();
        let mut heights = [Some(2_000_000), Some(2_000_001), None].into_iter();
        let checks = board
            .check_height(LIMIT, |target, id| {
                assert_eq!(target, board.target);
                assert_eq!(id, ids.next().unwrap());
                heights.next().unwrap()
            })
            .unwrap();
        assert_eq!(checks.len(), 3);
        assert_eq!(checks[0].outcome, Outcome::WithinLimit { height_nm: 2_000_000 });
        assert_eq!(checks[1].outcome, Outcome::ExceedsLimit { height_nm: 2_000_001 });
        assert_eq!(checks[2].outcome, Outcome::Unknown);
    }

    #[test]
    fn class_area_and_side_follow_placement_and_undo() {
        let mut session = routed_fixture();
        let first = view(&session).footprints().next().unwrap().into_owned();
        session.apply(part_groups::CREATE, &json!({"name":"Tall", "expected_revision":session.revision()})).unwrap();
        let group = session.project().unwrap().part_groups().groups[0].id;
        session
            .apply(part_groups::SET_GROUPS, &json!({"part_instance":first.component,"groups":[group],"expected_revision":session.revision()}))
            .unwrap();
        let min = first.position;
        let max = Point { x_nm: min.x_nm + 1_000_000, y_nm: min.y_nm + 1_000_000 };
        let rule = HeightRule { group: Some(group), area: Some((min, max)), side: Some(Side::Front), ..LIMIT };
        let check = |session: &crate::Session, rule| view(session).check_height(rule, |_, _| Some(3_000_000)).unwrap();
        let before = check(&session, rule);
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].footprint, first.id);
        assert_eq!(check(&session, HeightRule { area: None, ..rule }), before);
        session
            .apply(
                SET_FOOTPRINT_TRANSFORM,
                &json!({"footprint":first.id,"x_nm":max.x_nm+1,"y_nm":max.y_nm,"rotation":90,"side":"back","expected_revision":session.revision()}),
            )
            .unwrap();
        let back = HeightRule { side: Some(Side::Back), ..rule };
        assert!(check(&session, back).is_empty());
        assert!(check(&session, HeightRule { area: None, ..rule }).is_empty());
        let moved = check(&session, HeightRule { area: None, ..back });
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].side, Side::Back);
        assert_eq!(moved[0].outcome, Outcome::ExceedsLimit { height_nm: 3_000_000 });
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(check(&session, rule), before);
    }

    #[test]
    fn rejects_unresolvable_scopes_before_requesting_heights() {
        let session = routed_fixture();
        let mut board = view(&session);
        let p = Point { x_nm: 0, y_nm: 0 };
        let mut requests = 0;
        let mut resolve = |_: BoardTarget, _: &str| {
            requests += 1;
            None
        };
        for rule in [HeightRule { group: Some(Uuid::nil()), ..LIMIT }, HeightRule { area: Some((p, p)), ..LIMIT }] {
            assert!(board.check_height(rule, &mut resolve).is_err());
        }
        board.target.board = Uuid::nil();
        assert!(board.check_height(LIMIT, resolve).is_err());
        assert_eq!(requests, 0);
    }
}
