//! Driving placement dimensions without a solver. A driving row places its second pick from its
//! first pick in closed form along one board axis. Each placement axis has at most one driving
//! row, so the rows on an axis form a tree rooted at the board origin or at free placements.

use super::{
    Kind, Relation, State,
    catalog::{self, Axis, Measure},
    transaction::{pick_literal, reason},
};
use crate::{CommandError, Project};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// One tree node: a native placement ID, or `None` for the board origin.
type Node = Option<u64>;

impl Kind {
    /// The board axis a driving row of this kind sets, or `None` when the kind only measures.
    pub(super) fn driving_axis(self) -> Option<Axis> {
        match self {
            Self::Horizontal => Some(Axis::X),
            Self::Vertical => Some(Axis::Y),
            _ => None,
        }
    }
}

impl Relation {
    /// The axis this row currently sets: a live driving row of an axis kind.
    pub(super) fn sets(&self) -> Option<Axis> {
        (self.driving && matches!(self.state, State::Ok {})).then(|| self.kind.driving_axis()).flatten()
    }

    /// The anchor (first pick) and the driven placement (second pick) of this row.
    fn ends(&self) -> (Node, Option<u64>) {
        (self.refs[0].footprint().map(|(id, _)| id), self.refs[1].footprint().map(|(id, _)| id))
    }
}

/// The driving rows on one axis keyed by the placement each one sets.
struct Tree<'a> {
    parents: BTreeMap<u64, &'a Relation>,
}

impl<'a> Tree<'a> {
    /// Collect the rows that set `axis`, except `skip`. A second row on one placement axis
    /// returns the ID of the first one as the error.
    fn new(rows: &'a [Relation], axis: Axis, skip: Option<Uuid>) -> Result<Self, Uuid> {
        let mut parents = BTreeMap::new();
        for row in rows.iter().filter(|row| Some(row.id) != skip && row.sets() == Some(axis)) {
            if let (_, Some(driven)) = row.ends()
                && let Some(first) = parents.insert(driven, row)
            {
                return Err(first.id);
            }
        }
        Ok(Self { parents })
    }

    /// Walk from `node` to its root. `None` means the walk did not end, so the rows form a loop.
    fn root(&self, mut node: Node) -> Option<Node> {
        for _ in 0..=self.parents.len() {
            match node.and_then(|id| self.parents.get(&id)) {
                Some(row) => node = row.ends().0,
                None => return Some(node),
            }
        }
        None
    }

    /// `node` and every placement placed from it, directly or through other rows on this axis.
    fn subtree(&self, node: u64) -> BTreeSet<u64> {
        let mut found = BTreeSet::from([node]);
        let mut next = vec![node];
        while let Some(parent) = next.pop() {
            for (&child, _) in self.parents.iter().filter(|(_, row)| row.ends().0 == Some(parent)) {
                if found.insert(child) {
                    next.push(child);
                }
            }
        }
        found
    }
}

/// Check stored rows: only axis kinds drive, one driving row per placement axis, and no loop.
pub(super) fn validate(rows: &[Relation]) -> Result<(), String> {
    if rows.iter().any(|row| row.driving && row.kind.driving_axis().is_none()) {
        return Err("only horizontal and vertical board relations can be driving".into());
    }
    for axis in [Axis::X, Axis::Y] {
        let tree = Tree::new(rows, axis, None).map_err(|_| "a placement axis can have only one driving relation".to_owned())?;
        if tree.parents.keys().any(|&id| tree.root(Some(id)).is_none()) {
            return Err("driving relations must not form a loop".into());
        }
    }
    Ok(())
}

/// What a driving edit does to the board: the axis, the signed move and the placements that move.
pub(super) struct Motion {
    pub(super) axis: Axis,
    pub(super) delta_nm: i64,
    pub(super) moved: BTreeSet<u64>,
}

/// Set row `index` driving or reference and its value, and return the closed-form motion.
/// The second pick moves with everything placed from it on that axis; the first pick stays.
/// An explicit value uses the live side, or the stored side when the projection is zero.
/// A second driving row on a set axis is refused naming the first row, or kept as a reference
/// when the existing rows already imply its current value.
pub(super) fn drive(
    project: &Project,
    rows: &mut [Relation],
    index: usize,
    driving: Option<bool>,
    value_nm: Option<i64>,
) -> Result<Option<Motion>, CommandError> {
    let row = &rows[index];
    if !driving.unwrap_or(row.driving) {
        if value_nm.is_some() {
            return Err(CommandError::InvalidParams("A reference dimension only measures. Make it driving to set its value.".into()));
        }
        rows[index].driving = false;
        return Ok(None);
    }
    let Some(axis) = row.kind.driving_axis() else {
        let message = if row.kind == Kind::Aligned {
            "Slanted distances only measure; they cannot place a part."
        } else if row.last_resolved.into_iter().any(super::Witness::slanted) {
            "Distances to a slanted edge only measure; they cannot place a part."
        } else {
            "Only horizontal and vertical dimensions can place a part."
        };
        return Err(reason("not_driving", message, json!({"id":row.id})));
    };
    let resolver = catalog::Resolver::new(project);
    let Some(Measure::Projection { signed_nm: measured, .. }) = catalog::live_measure(&resolver, row) else {
        return Err(reason("lost_reference", "Re-pick the lost reference before the dimension can place a part.", json!({"id":row.id})));
    };
    let (value, side) = if let Some(value) = value_nm {
        let side = (measured != 0).then(|| measured.signum() as i8).or(row.side);
        (Some(value), side)
    } else if row.driving {
        (row.value, row.side)
    } else {
        pick_literal(row.kind, Measure::Projection { axis, signed_nm: measured, witnesses: row.last_resolved })?
    };
    let target = value
        .zip(side)
        .map(|(value, side)| value * i64::from(side))
        .ok_or_else(|| CommandError::InvalidParams("A driving dimension needs a value.".into()))?;
    let id = row.id;
    let (anchor, driven) = row.ends();
    let driven = driven.ok_or_else(|| CommandError::InvalidParams("The second pick of a driving dimension must be a part.".into()))?;
    let tree = Tree::new(rows, axis, Some(id)).map_err(|first| CommandError::InvalidParams(format!("Dimension {first} already sets this axis.")))?;
    let (anchor_root, driven_root) = (tree.root(anchor), tree.root(Some(driven)));
    let first = match tree.parents.get(&driven) {
        Some(first) => Some(first.id),
        // The anchor already hangs from the driven part, so this row would close a loop.
        None if anchor_root == Some(Some(driven)) => anchor.and_then(|a| tree.parents.get(&a)).map(|row| row.id),
        None => None,
    };
    if let Some(first) = first {
        if anchor_root == driven_root && target == measured {
            rows[index].driving = false;
            return Ok(None);
        }
        let axis = if axis == Axis::X { "x" } else { "y" };
        return Err(reason(
            "axis_already_set",
            &format!("Dimension {first} already sets the {axis} position of this part. Edit that dimension, or keep this one as a reference."),
            json!({"id":id,"first":first}),
        ));
    }
    let moved = if target == measured { BTreeSet::new() } else { tree.subtree(driven) };
    let row = &mut rows[index];
    (row.driving, row.value, row.side) = (true, value, side);
    Ok(Some(Motion { axis, delta_nm: target - measured, moved }))
}
