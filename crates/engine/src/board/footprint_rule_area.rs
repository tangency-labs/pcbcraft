//! Footprint-owned copper restrictions resolved in the placed footprint's coordinate frame.

use super::{
    definition::{MAX_OFFSET_NM, valid_id},
    padstack::{CopperSelector, copper_order},
    view::BoardView,
    zones::{self, PourKeepout},
};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_AREAS: usize = 128;

/// A reusable rule area with physical copper selectors relative to its mounting side.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleArea {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub name: Option<String>,
    pub boundary: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Vec<Point>>,
    pub layers: Vec<CopperSelector>,
    pub disallow: [Restriction; 1],
}

impl RuleArea {
    /// Borrow the exterior followed by its enclosed openings.
    pub fn rings(&self) -> impl Iterator<Item = &[Point]> {
        std::iter::once(self.boundary.as_slice()).chain(self.holes.iter().map(Vec::as_slice))
    }
}

/// Copper exclusion evaluated by the native zone geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Restriction {
    Pours,
}

pub(crate) fn validate(areas: &[RuleArea]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    if areas.len() > MAX_AREAS || areas.iter().map(point_count).sum::<usize>() > zones::MAX_TOTAL_POINTS {
        return Err("Footprint rule areas exceed the geometry limit.".into());
    }
    for area in areas {
        if !valid_id(&area.id)
            || !ids.insert(&area.id)
            || area
                .name
                .as_ref()
                .is_some_and(|name| name.trim() != name || name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control))
            || area.layers.is_empty()
            || area.layers.len() > 64
            || area.layers.iter().copied().collect::<BTreeSet<_>>().len() != area.layers.len()
            || area.layers.iter().any(|layer| matches!(layer, CopperSelector::Inner { index: 0 | 63.. }))
            || area
                .boundary
                .iter()
                .chain(area.holes.iter().flatten())
                .any(|point| point.x_nm.unsigned_abs() > MAX_OFFSET_NM as u64 || point.y_nm.unsigned_abs() > MAX_OFFSET_NM as u64)
        {
            return Err(format!("Invalid footprint rule area {:?}.", area.id));
        }
        zones::material(&area.boundary, &area.holes)?;
    }
    Ok(())
}

pub(crate) fn point_count(area: &RuleArea) -> usize {
    area.rings().map(<[Point]>::len).sum()
}

/// Check reusable selectors without projecting or building geometry.
pub(crate) fn compatible(areas: &[RuleArea], order: &[uuid::Uuid], bottom: bool) -> bool {
    areas.iter().flat_map(|area| &area.layers).all(|selector| selector.resolve(order, bottom).is_some())
}

/// Validate all saved placements without consulting unused library definitions.
pub(crate) fn validate_board(board: &super::Board) -> Result<(), String> {
    if !board.definitions.values().any(|definition| !definition.rule_areas.is_empty()) {
        return Ok(());
    }
    let order = board.setup.as_ref().map(copper_order).unwrap_or_default();
    for footprint in board.footprints() {
        validate_placement(board, footprint, &order)?;
    }
    Ok(())
}

pub(crate) fn validate_placement(board: &super::Board, footprint: &super::Footprint, order: &[uuid::Uuid]) -> Result<(), String> {
    if let Some(definition) = board.definition_for(footprint)
        && !compatible(&definition.rule_areas, order, footprint.bottom)
    {
        return Err(format!("Footprint {} rule areas require a compatible copper stackup.", footprint.id));
    }
    Ok(())
}

/// Keep authored selectors bound to the same physical layers through a stackup edit.
pub(super) fn validate_topology_change(
    board: &super::Board,
    before: &super::setup::BoardSetup,
    after: &super::setup::BoardSetup,
) -> Result<(), String> {
    let (old, new) = (copper_order(before), copper_order(after));
    if old == new {
        return Ok(());
    }
    for footprint in board.footprints() {
        if let Some(definition) = board.definition_for(footprint)
            && definition
                .rule_areas
                .iter()
                .flat_map(|area| &area.layers)
                .any(|selector| selector.resolve(&old, footprint.bottom) != selector.resolve(&new, footprint.bottom))
        {
            return Err(format!("The stackup change would move a footprint {} rule area to a different layer.", footprint.id));
        }
    }
    Ok(())
}

/// Resolve each footprint's own exclusions on the board where it is placed.
pub(super) fn placed(view: BoardView<'_>) -> Result<Vec<PourKeepout>, String> {
    let board = &view.project().board;
    if !board.definitions.values().any(|definition| !definition.rule_areas.is_empty()) {
        return Ok(Vec::new());
    }
    let order = board.setup.as_ref().map(copper_order).unwrap_or_default();
    let mut result = Vec::new();
    let mut vertices = 0;
    for footprint in board.footprints() {
        let Some(definition) = board.definition_for(footprint) else { continue };
        for area in &definition.rule_areas {
            vertices += point_count(area);
            if vertices > zones::MAX_TOTAL_POINTS {
                return Err("Placed footprint rule areas exceed the board keepout geometry limit.".into());
            }
            let name = format!("Footprint {} rule area {}", footprint.id, area.name.as_deref().unwrap_or(&area.id));
            let layers = area
                .layers
                .iter()
                .map(|selector| selector.resolve(&order, footprint.bottom))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("{name} requires a compatible copper stackup."))?;
            let project = |ring: &[Point]| ring.iter().copied().map(|point| footprint.point(point)).collect();
            result.push(PourKeepout { name, layers, points: project(&area.boundary), holes: area.holes.iter().map(|ring| project(ring)).collect() });
        }
    }
    Ok(result)
}
