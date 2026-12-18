//! Opt-in fill geometry for `pcb.inspect_zone_fill`.
//!
//! The default inspection reports per-zone counts only. With `geometry: true` a ready result also
//! carries each retained island's exact boundary as the fill model stores it: straight pieces and
//! circular arcs in board nanometres, never flattened. Optional zone and region filters select
//! whole islands, and a vertex limit keeps the reply bounded. Everything here reads an already
//! completed fill; it never schedules work, changes the revision or adds history.
use super::Fill;
use crate::{CommandError, Session};
use pcbcraft_geometry::planar::{Boundary, Edge};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Boundary vertices returned when the request gives no `max_points`.
pub const DEFAULT_POINTS: usize = 16_384;
/// Largest accepted `max_points`. This bounds the vertex list, not the complete reply: island
/// bounds and the status diagnostics add to it, so the live dispatcher checks the whole frame and
/// refuses one over its limit with `cap_exceeded`.
pub const MAX_POINTS: usize = 65_536;

/// What a geometry inspection returns: optional zone and region filters and a vertex budget.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GeometryRequest {
    /// Only these zones, when given.
    pub zones: Option<BTreeSet<Uuid>>,
    /// Minimum x, minimum y, maximum x and maximum y of the selecting box, inclusive.
    pub region: Option<[f64; 4]>,
    /// The most boundary vertices returned; whole islands past it are omitted.
    pub max_points: usize,
}

impl GeometryRequest {
    /// Read the geometry options from schema-checked parameters. Returns `None` when `geometry`
    /// is absent or false. Refuses `zones`, `region` or `max_points` without `geometry: true`,
    /// so a filter is never silently ignored.
    pub(crate) fn parse(params: &Value) -> Result<Option<Self>, CommandError> {
        if params.get("geometry").and_then(Value::as_bool) != Some(true) {
            if let Some(name) = ["zones", "region", "max_points"].into_iter().find(|name| params.get(*name).is_some()) {
                return Err(CommandError::InvalidParams(format!("`{name}` applies only with `geometry: true`")));
            }
            return Ok(None);
        }
        let zones = match params.get("zones").and_then(Value::as_array) {
            None => None,
            Some(ids) => Some(
                ids.iter()
                    .map(|id| {
                        id.as_str()
                            .and_then(|id| Uuid::parse_str(id).ok())
                            .ok_or_else(|| CommandError::InvalidParams("`zones` must contain zone UUIDs".into()))
                    })
                    .collect::<Result<_, _>>()?,
            ),
        };
        let region = match params.get("region") {
            None => None,
            Some(value) => Some(parse_region(value).map_err(|message| CommandError::InvalidParams(format!("`region` {message}")))?.map(|n| n as f64)),
        };
        let max_points = match params.get("max_points") {
            None => DEFAULT_POINTS,
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAX_POINTS).contains(n))
                .ok_or_else(|| CommandError::InvalidParams(format!("`max_points` must be from 1 to {MAX_POINTS}")))?,
        };
        Ok(Some(Self { zones, region, max_points }))
    }
}

/// Parse a `{min_x_nm, min_y_nm, max_x_nm, max_y_nm}` box of whole nanometres within the board
/// coordinate bounds. Refuses missing or extra fields and a minimum above its maximum; an empty
/// box (equal minimum and maximum) selects islands touching that line or point.
pub(crate) fn parse_region(value: &Value) -> Result<[i64; 4], &'static str> {
    const MESSAGE: &str =
        "must be {min_x_nm, min_y_nm, max_x_nm, max_y_nm} in whole nanometres within the board bounds, each minimum at most its maximum";
    let object = value.as_object().filter(|object| object.len() == 4).ok_or(MESSAGE)?;
    let limit = crate::schematic::MAX_CENTER_NM;
    let mut bounds = [0; 4];
    for (slot, name) in bounds.iter_mut().zip(["min_x_nm", "min_y_nm", "max_x_nm", "max_y_nm"]) {
        *slot = object.get(name).and_then(Value::as_i64).filter(|n| (-limit..=limit).contains(n)).ok_or(MESSAGE)?;
    }
    if bounds[0] > bounds[2] || bounds[1] > bounds[3] {
        return Err(MESSAGE);
    }
    Ok(bounds)
}

/// Whether two closed `[min_x, min_y, max_x, max_y]` boxes share at least one point.
fn touches(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// One boundary piece: its start vertex, plus centre, radius and signed sweep for an arc.
/// A positive sweep turns from +x toward +y in board coordinates.
fn edge(edge: &Edge) -> Value {
    match *edge {
        Edge::Line { start_nm } => json!({"start_nm":start_nm}),
        Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
            json!({"start_nm":start_nm,"center_nm":center_nm,"radius_nm":radius_nm,"sweep_rad":sweep_rad})
        }
    }
}

/// Number of vertices a boundary contributes: one per piece of its outer loop and holes.
fn vertices(boundary: &Boundary) -> usize {
    boundary.outer.len() + boundary.holes.iter().map(Vec::len).sum::<usize>()
}

/// Build the `geometry` section for one ready fill. Zones keep the fill's own order (priority,
/// then UUID) and islands their retained order, so the output and any truncation are
/// deterministic. An island is selected when its zone passes `zones` and its conservative
/// bounds touch `region`; selected islands are returned whole in order until the next one
/// would exceed `max_points`, after which every remaining selected island is counted in
/// `omitted_islands` and `truncated` is true. Zones with no returned island are left out.
/// A zone on several layers has one entry per layer, each naming its `layer`.
///
/// # Errors
/// Returns the geometry kernel's message when a retained boundary has a free-form curve,
/// which has no exact line/arc form.
pub(crate) fn geometry(fill: &Fill, request: &GeometryRequest) -> Result<Value, String> {
    let mut points = 0_usize;
    let mut omitted = 0_usize;
    let mut truncated = false;
    let mut zones = Vec::new();
    for zone in fill.zones.iter().filter(|zone| request.zones.as_ref().is_none_or(|ids| ids.contains(&zone.id))) {
        let mut islands = Vec::new();
        for (index, island) in zone.islands.iter().enumerate() {
            let Some(bounds) = island.region.bounds_nm() else { continue };
            if request.region.is_some_and(|region| !touches(bounds, region)) {
                continue;
            }
            if truncated {
                omitted += 1;
                continue;
            }
            let boundaries = island.region.boundaries().map_err(|error| format!("Zone {} island {index}: {error}", zone.id))?;
            let count: usize = boundaries.iter().map(vertices).sum();
            if points + count > request.max_points {
                truncated = true;
                omitted += 1;
                continue;
            }
            points += count;
            for boundary in &boundaries {
                let holes: Vec<Vec<Value>> = boundary.holes.iter().map(|hole| hole.iter().map(edge).collect()).collect();
                islands.push(json!({"index":index,"bounds_nm":bounds,"outer":boundary.outer.iter().map(edge).collect::<Vec<_>>(),"holes":holes}));
            }
        }
        if !islands.is_empty() {
            zones.push(json!({"id":zone.id,"net":zone.net,"layer":zone.layer,"islands":islands}));
        }
    }
    Ok(json!({"max_points":request.max_points,"points":points,"truncated":truncated,"omitted_islands":omitted,"zones":zones}))
}

impl Session {
    /// Run `pcb.inspect_zone_fill`. Without `geometry` the report is exactly
    /// [`Session::zone_fill_status`]. With it, every `zones` UUID must name a zone on the
    /// addressed board, and a ready result gains a `geometry` section built from the same fill
    /// the counts describe. Pending, unfilled and unavailable results carry no geometry. Never
    /// starts calculation, waits for a worker or changes the revision, files or history.
    pub(crate) fn inspect_zone_fill(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let Some(request) = GeometryRequest::parse(params)? else {
            return self.zone_fill_status(target);
        };
        if let Some(ids) = &request.zones {
            let view = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
            if let Some(unknown) = ids.iter().find(|id| !view.zones().iter().any(|zone| zone.id == **id)) {
                return Err(CommandError::InvalidParams(format!("Zone {unknown} is not on this board.")));
            }
        }
        let (mut report, fill) = self.zone_fill_report(target)?;
        if let Some(fill) = fill {
            report["zone_fill"]["result"]["geometry"] = geometry(&fill, &request).map_err(CommandError::Unavailable)?;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests;
