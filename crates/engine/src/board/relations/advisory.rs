//! Bounded read-only projections of authored relations, shared by DRC, relation queries and
//! the PCB canvas.

use super::{
    Kind, MAX_RELATIONS, Point, Reference, State, Witness,
    catalog::{self, Axis, Measure},
};
use crate::Project;
use serde::Serialize;
use serde_json::Number;
use uuid::Uuid;

/// Separate relation results, never counted as native DRC violations or used as edit authority.
/// Serialized as the existing ordered array of driving, reference, suppressed and lost rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct RelationAdvisory(Vec<Row>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Row {
    id: Uuid,
    kind: Kind,
    refs: [Reference; 2],
    datum: u8,
    label: Option<Point>,
    axes_set: Vec<Axis>,
    suppressed: bool,
    #[serde(flatten)]
    status: Status,
}

type ReportMeasure = Measure<Option<Number>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Status {
    /// A driving row with its signed target on its axis and the live measure.
    Driving {
        target_nm: i64,
        measure: ReportMeasure,
    },
    Reference {
        measure: ReportMeasure,
    },
    Suppressed {
        measure: ReportMeasure,
    },
    Lost {
        #[serde(flatten)]
        loss: Loss,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum Loss {
    LostReference { since_revision: u64, last_resolved: [Witness; 2] },
    UnresolvedReference,
}

impl RelationAdvisory {
    /// Omit the section without authored rows. Work is limited by the native relation/field
    /// bounds, and saved witnesses go only into the latched display case, never the resolver.
    pub(in crate::board) fn capture(project: &Project) -> Option<Self> {
        let relations = &project.board.relations.as_ref()?.relations;
        if relations.is_empty() {
            return None;
        }
        let resolver = catalog::Resolver::new(project);
        Some(Self(
            relations
                .iter()
                .take(MAX_RELATIONS)
                .map(|row| {
                    let status = match row.state {
                        State::Lost { since_revision } => {
                            Status::Lost { loss: Loss::LostReference { since_revision, last_resolved: row.last_resolved } }
                        }
                        State::Ok {} => match catalog::live_measure(&resolver, row) {
                            Some(measure) if row.driving => Status::Driving {
                                target_nm: row.value.zip(row.side).map_or(0, |(value, side)| value * i64::from(side)),
                                measure: measure.for_report(),
                            },
                            Some(measure) if row.suppressed => Status::Suppressed { measure: measure.for_report() },
                            Some(measure) => Status::Reference { measure: measure.for_report() },
                            None => Status::Lost { loss: Loss::UnresolvedReference },
                        },
                    };
                    Row {
                        id: row.id,
                        kind: row.kind,
                        refs: row.refs.clone(),
                        datum: row.datum,
                        label: row.label,
                        axes_set: row.sets().into_iter().collect(),
                        suppressed: row.suppressed,
                        status,
                    }
                })
                .collect(),
        ))
    }
}

/// One live placement dimension or alignment relation as a canvas draws it, in board space.
/// Display only: nothing here is stored, resolved again or used as edit authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementDimension {
    /// The measured point of each pick, first then second; an edge pick gives its midpoint.
    pub anchors: [Point; 2],
    /// The value line: from the first anchor to the second anchor's foot along the measured
    /// direction. An alignment relation joins the two anchors.
    pub ends: [Point; 2],
    /// The distance shown, in whole nanometres; `None` for an alignment relation.
    pub value_nm: Option<i64>,
    /// Whether the value places the second pick (driving) rather than only measuring it.
    pub driving: bool,
    /// The stored label position, when the relation has one.
    pub label: Option<Point>,
}

impl crate::board::view::BoardView<'_> {
    /// Live placement dimensions and alignment relations of this board, in authored order. Lost
    /// rows and rows whose picks no longer resolve are left out: they have no live geometry. A
    /// board without relations returns at once without building a resolver.
    pub fn placement_dimensions(self) -> Vec<PlacementDimension> {
        self.dimensions(None)
    }

    /// [`Self::placement_dimensions`] with one footprint shown at a disposable pose, as while the
    /// canvas moves it: the picks on `footprint` (a view id such as `footprint-7`) go through
    /// `pose` before they are measured. Nothing is stored; an unknown id measures every row as
    /// committed.
    pub fn placement_dimensions_posed(self, footprint: &str, pose: &dyn Fn(Point) -> Point) -> Vec<PlacementDimension> {
        let id = footprint.strip_prefix("footprint-").and_then(|digits| digits.parse::<u64>().ok());
        self.dimensions(id.map(|id| (id, pose)))
    }

    /// Measure each live row, moving the witnesses of picks on the posed footprint, if any.
    fn dimensions(self, posed: Option<(u64, &dyn Fn(Point) -> Point)>) -> Vec<PlacementDimension> {
        let project = self.project();
        let Some(relations) = project.board.relations.as_deref() else { return Vec::new() };
        let resolver = catalog::Resolver::new(project);
        let pose = |reference: &Reference, witness: Witness| match posed {
            Some((id, pose)) if reference.footprint().is_some_and(|(footprint, _)| footprint == id) => match witness {
                Witness::Point { at } => Witness::Point { at: pose(at) },
                Witness::Segment { a, b } => Witness::Segment { a: pose(a), b: pose(b) },
            },
            _ => witness,
        };
        relations
            .relations
            .iter()
            .take(MAX_RELATIONS)
            .filter(|row| matches!(row.state, State::Ok {}))
            .filter_map(|row| {
                let measure = catalog::measure_posed(&resolver, row.kind, &row.refs, pose)?;
                Some(PlacementDimension { driving: row.driving, label: row.label, ..PlacementDimension::of(row.kind, measure) })
            })
            .collect()
    }
}

/// The point an anchor measures from: the point itself, or the middle of an edge.
fn anchor(witness: Witness) -> Point {
    match witness {
        Witness::Point { at } => at,
        Witness::Segment { a, b } => Point { x_nm: a.x_nm + (b.x_nm - a.x_nm) / 2, y_nm: a.y_nm + (b.y_nm - a.y_nm) / 2 },
    }
}

impl PlacementDimension {
    /// Lay out the value line of one live measure. A projection runs along its board axis from
    /// the first anchor; a perpendicular measure runs along the edge normal; an aligned distance
    /// and an alignment relation join the anchors.
    fn of(kind: Kind, measure: Measure) -> Self {
        let anchors = measure.witnesses().map(anchor);
        let [first, second] = anchors;
        let (ends, value_nm) = match measure {
            Measure::Projection { axis, signed_nm, .. } => {
                let foot = match axis {
                    Axis::X => Point { x_nm: second.x_nm, y_nm: first.y_nm },
                    Axis::Y => Point { x_nm: first.x_nm, y_nm: second.y_nm },
                };
                (if matches!(kind, Kind::AlignH | Kind::AlignV) { anchors } else { [first, foot] }, Some(signed_nm.abs()))
            }
            Measure::Perpendicular { signed_nm, witnesses } => {
                // The edge is the first witness of a gap, or whichever pick is an edge.
                let edge = witnesses.into_iter().find(|w| matches!(w, Witness::Segment { .. })).unwrap_or(witnesses[0]);
                ([first, perpendicular_foot(first, second, edge)], Some(signed_nm.abs()))
            }
            Measure::Aligned { distance_nm, .. } => (anchors, Some(distance_nm.round() as i64)),
        };
        let value_nm = value_nm.filter(|_| !matches!(kind, Kind::AlignH | Kind::AlignV));
        Self { anchors, ends, value_nm, driving: false, label: None }
    }
}

/// Where `point` lands when it slides along `edge` onto the edge's normal through `from`.
fn perpendicular_foot(from: Point, point: Point, edge: Witness) -> Point {
    let Witness::Segment { a, b } = edge else { return point };
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let length = dx.hypot(dy);
    if length == 0. {
        return point;
    }
    let (nx, ny) = (-dy / length, dx / length);
    let distance = (point.x_nm - from.x_nm) as f64 * nx + (point.y_nm - from.y_nm) as f64 * ny;
    Point { x_nm: from.x_nm + (distance * nx).round() as i64, y_nm: from.y_nm + (distance * ny).round() as i64 }
}
