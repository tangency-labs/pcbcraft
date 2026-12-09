//! Which units of a new multi-unit part `schematic.place_part` places, and where.
//!
//! Units are laid out row by row in a grid of `columns` cells, the first unit at the requested
//! point. Each cell is sized from the units' own bodies and pin ends, so neighbours never overlap,
//! and positions stay on the schematic grid so pins still meet wires.
use crate::{
    CommandError,
    schematic::{GRID_NM, MAX_CENTER_NM, Point, SymbolDefinition, overlaps::drawing_extent},
};
use serde_json::Value;

/// The most units one placement lays out; a native symbol has at most this many.
pub(crate) const MAX_PLACED_UNITS: u64 = 32;
/// The widest clear gap a caller may ask for between neighbouring units.
pub(crate) const MAX_UNIT_SPACING_NM: i64 = 200 * GRID_NM;
/// The clear gap between neighbouring units when the caller gives none: room for a field line.
pub(crate) const DEFAULT_UNIT_SPACING_NM: i64 = 4 * GRID_NM;

/// Whether `value` is `"all"` or 1 to [`MAX_PLACED_UNITS`] distinct valid unit IDs.
pub(crate) fn valid_units(value: &Value) -> bool {
    if value.as_str() == Some("all") {
        return true;
    }
    value.as_array().is_some_and(|ids| {
        (1..=MAX_PLACED_UNITS as usize).contains(&ids.len())
            && ids.iter().all(|id| id.as_str().is_some_and(crate::board::definition::valid_id))
            && ids.iter().filter_map(Value::as_str).collect::<std::collections::BTreeSet<_>>().len() == ids.len()
    })
}

/// The unit IDs to place, in placement order. Without `units` this is the single `unit` (or the
/// definition's first unit), as before. `"all"` lists every unit in definition order; a list keeps
/// its own order. Giving both `unit` and `units`, an unknown unit or a repeated one is refused,
/// before anything changes.
pub(crate) fn requested(definition: &SymbolDefinition, params: &Value) -> Result<Vec<String>, CommandError> {
    let Some(units) = params.get("units") else {
        return Ok(vec![params["unit"].as_str().unwrap_or(definition.unit_id()).to_owned()]);
    };
    if params.get("unit").is_some() {
        return Err(CommandError::InvalidParams("Give `unit` or `units`, not both.".into()));
    }
    if units.as_str() == Some("all") {
        return Ok(definition.units.iter().map(|unit| unit.unit_id().to_owned()).collect());
    }
    let mut chosen: Vec<String> = Vec::new();
    for id in units.as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !definition.units.iter().any(|unit| unit.unit_id() == id) {
            return Err(CommandError::NotFound(format!("This part has no unit `{id}`.")));
        }
        if chosen.iter().any(|seen| seen == id) {
            return Err(CommandError::InvalidParams(format!("Unit `{id}` is listed more than once.")));
        }
        chosen.push(id.to_owned());
    }
    if chosen.is_empty() {
        return Err(CommandError::InvalidParams("`units` must be \"all\" or list at least one unit ID.".into()));
    }
    Ok(chosen)
}

/// A unit's extent around its own origin after `turns`: its body strokes, every pin end and
/// the strokes of integrated pin leads.
/// A unit with neither is a single grid step around its origin.
fn footprint(definition: &SymbolDefinition, unit: &str, turns: u8) -> Option<(Point, Point)> {
    let unit = definition.units.iter().find(|drawing| drawing.unit_id() == unit)?;
    let mut points = unit.pin_positions(Point { x_nm: 0, y_nm: 0 }, turns, false);
    points.extend(drawing_extent(unit, turns, false).into_iter().flat_map(|body| [body.min, body.max]));
    // Integrated pin leads are not in the body extent; their stroke ends are.
    for shape in unit.graphics() {
        if let crate::schematic::Shape::Graphic(graphic) = shape
            && !matches!(graphic.geometry, crate::library_graphics::Geometry::Text { .. })
        {
            points.extend(graphic.paths().into_iter().flatten().map(|point| {
                let (x_nm, y_nm) = crate::schematic::place(point.x_nm, point.y_nm, turns, false);
                Point { x_nm, y_nm }
            }));
        }
    }
    let Some(first) = points.first().copied() else {
        return Some((Point { x_nm: -GRID_NM, y_nm: -GRID_NM }, Point { x_nm: GRID_NM, y_nm: GRID_NM }));
    };
    Some(points.iter().fold((first, first), |(min, max), p| {
        (Point { x_nm: min.x_nm.min(p.x_nm), y_nm: min.y_nm.min(p.y_nm) }, Point { x_nm: max.x_nm.max(p.x_nm), y_nm: max.y_nm.max(p.y_nm) })
    }))
}

/// Round `nm` up to the next whole grid step.
fn grid_ceil(nm: i64) -> i64 {
    nm.div_euclid(GRID_NM) * GRID_NM + if nm.rem_euclid(GRID_NM) == 0 { 0 } else { GRID_NM }
}

/// Positions for `units`, the first exactly at `anchor`, the rest filling `columns` cells per row
/// left to right, then rows downward. Each column is as wide, and each row as tall, as its
/// largest unit plus one grid step of rounding slack; neighbouring cells are `spacing_nm` apart
/// (rounded up to the grid). Every unit's left and top edges line up with its cell's. A layout
/// that would put a unit's origin past the schematic bounds is refused.
pub(crate) fn layout(
    definition: &SymbolDefinition,
    units: &[String],
    anchor: Point,
    turns: u8,
    columns: usize,
    spacing_nm: i64,
) -> Result<Vec<Point>, CommandError> {
    let columns = columns.clamp(1, units.len().max(1));
    let extents = units
        .iter()
        .map(|unit| footprint(definition, unit, turns).ok_or_else(|| CommandError::NotFound(format!("This part has no unit `{unit}`."))))
        .collect::<Result<Vec<_>, _>>()?;
    let rows = units.len().div_ceil(columns);
    let gap = grid_ceil(spacing_nm.max(0));
    let mut widths = vec![0; columns];
    let mut heights = vec![0; rows];
    for (index, (min, max)) in extents.iter().enumerate() {
        let (column, row) = (index % columns, index / columns);
        widths[column] = widths[column].max(grid_ceil(max.x_nm - min.x_nm) + GRID_NM);
        heights[row] = heights[row].max(grid_ceil(max.y_nm - min.y_nm) + GRID_NM);
    }
    let starts = |sizes: &[i64]| sizes.iter().scan(0i64, |at, size| Some(std::mem::replace(at, *at + size + gap))).collect::<Vec<_>>();
    let (left, top) = (starts(&widths), starts(&heights));
    let first = extents.first().map_or(Point { x_nm: 0, y_nm: 0 }, |(min, _)| *min);
    extents
        .iter()
        .enumerate()
        .map(|(index, (min, _))| {
            let (column, row) = (index % columns, index / columns);
            let at = Point {
                x_nm: anchor.x_nm + left[column] + grid_ceil(first.x_nm - min.x_nm),
                y_nm: anchor.y_nm + top[row] + grid_ceil(first.y_nm - min.y_nm),
            };
            if at.x_nm.abs() > MAX_CENTER_NM || at.y_nm.abs() > MAX_CENTER_NM {
                return Err(CommandError::InvalidParams(format!(
                    "Unit `{}` would land outside the schematic bounds; place the part nearer the sheet center or change `columns`.",
                    units[index]
                )));
            }
            Ok(at)
        })
        .collect()
}
