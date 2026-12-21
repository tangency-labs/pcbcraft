//! Per-zone fill metrics and opt-in geometry for `pcb.inspect_zone_fill`.
//!
//! The default inspection reports per-zone counts, exact copper coverage percentage and stitching
//! via counts derived from exact planar regions. With `geometry: true` a ready result also
//! carries each retained island's exact boundary as the fill model stores it: straight pieces and
//! circular arcs in board nanometres, never flattened. Optional zone and region filters select
//! whole islands, and a vertex limit keeps the reply bounded. Everything here reads an already
//! completed fill; it never schedules work, changes the revision or adds history.
use super::{Fill, ZoneFill};
use crate::{
    CommandError, Session,
    board::{track::Via, view::BoardView, zones::Zone},
};
use pcbcraft_geometry::planar::{Boundary, Edge, Operation, Regions};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Read-only per-zone fill metrics computed from exact planar regions without mutating state.
/// Shared by `pcb.inspect_zone_fill` and the Pour Inspector UI as the single source of truth.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneMetrics {
    pub id: Uuid,
    pub net: Uuid,
    pub layer: Uuid,
    pub priority: u16,
    pub islands: usize,
    pub dropped: usize,
    pub coverage_percent: f64,
    pub stitching_vias: usize,
}

/// Exact on-board area of the outline minus its holes. If either region covers the other's
/// bounding box, use the enclosed region's area; otherwise intersect the two regions.
fn reference_area_nm2(board: &Regions, board_bounds: Option<[f64; 4]>, board_area: f64, zone: Option<&Zone>) -> Result<f64, String> {
    let Some(zone) = zone else {
        return Ok(board_area);
    };
    let outline = super::zone_material(zone)?;
    let Some(outline_bounds) = outline.bounds_nm() else {
        return Ok(0.0);
    };
    if board.covers_box(outline_bounds).map_err(|e| e.to_string())? {
        return Ok(outline.area().map_err(|e| e.to_string())?.value_nm2.max(0.0));
    }
    if board_bounds.is_some_and(|bounds| outline.covers_box(bounds).unwrap_or(false)) {
        return Ok(board_area);
    }
    Ok(super::clip(&outline, board, Operation::Intersection)?.area().map_err(|e| e.to_string())?.value_nm2.max(0.0))
}

/// Construct the exact plated copper annulus (outer pad minus drill bore) of `via`.
/// Returns `Ok(None)` when the via has no positive copper ring (`diameter_nm <= drill_nm` or
/// non-positive diameter).
fn via_annulus(via: &Via) -> Result<Option<Regions>, String> {
    if via.diameter_nm <= 0 || via.diameter_nm <= via.drill_nm {
        return Ok(None);
    }
    let center = [via.at.x_nm, via.at.y_nm];
    if via.drill_nm > 0 {
        let outer_r = via.diameter_nm as f64 / 2.0;
        let inner_r = via.drill_nm as f64 / 2.0;
        Regions::circular_ring(center, (outer_r + inner_r) / 2.0, (outer_r - inner_r) / 2.0).map(Some).map_err(|e| e.to_string())
    } else {
        Regions::circle(center, via.diameter_nm).map(Some).map_err(|e| e.to_string())
    }
}

/// Count distinct vias on `view` whose plated copper annulus physically contacts any retained
/// island of `zone`. Skip explicit inactive or foreign net assignments. An unassigned via can
/// still join the zone's net through connectivity, so check its annulus contact too.
fn count_stitching_vias(view: BoardView<'_>, zone: &ZoneFill) -> Result<usize, String> {
    if zone.islands.is_empty() || view.vias().is_empty() {
        return Ok(0);
    }
    let island_bounds: Vec<Option<[f64; 4]>> = zone.islands.iter().map(|island| island.region.bounds_nm()).collect();
    let mut count = 0_usize;
    for via in view.vias().iter().filter(|via| via.reaches(zone.layer)) {
        if let Some(assignment) = via.net_assignment
            && (view.via_net_state(assignment) != "active" || assignment.net != zone.net)
        {
            continue;
        }
        if via.diameter_nm <= 0 || via.diameter_nm <= via.drill_nm {
            continue;
        }
        let radius = via.diameter_nm as f64 / 2.0;
        let x = via.at.x_nm as f64;
        let y = via.at.y_nm as f64;
        let via_bounds = [x - radius, y - radius, x + radius, y + radius];
        let mut annulus: Option<Regions> = None;
        let mut contacts = false;
        for (island, bounds) in zone.islands.iter().zip(&island_bounds) {
            let Some(bounds) = *bounds else { continue };
            if !super::cuts::near(bounds, via_bounds, 1.0) {
                continue;
            }
            if island.region.covers_box(via_bounds).map_err(|e| e.to_string())? {
                contacts = true;
                break;
            }
            if island.region.may_intersect_box(via_bounds).map_err(|e| e.to_string())? {
                let via_copper = match &annulus {
                    Some(region) => region,
                    None => {
                        let Some(region) = via_annulus(via)? else { break };
                        annulus.insert(region)
                    }
                };
                if !super::clip(&island.region, via_copper, Operation::Intersection)?.is_empty() {
                    contacts = true;
                    break;
                }
            }
        }
        if contacts {
            count += 1;
        }
    }
    Ok(count)
}

/// Compute exact read-only fill metrics (island count, copper coverage percentage and stitching
/// via count) for every `(zone, layer)` entry in `fill`, in `fill.zones` order. Never mutates
/// project state or schedules fill work.
pub fn summarize_fill(view: BoardView<'_>, fill: &Fill) -> Result<Vec<ZoneMetrics>, String> {
    if fill.zones.is_empty() {
        return Ok(Vec::new());
    }
    let board = super::board_region(view)?;
    let board_bounds = board.bounds_nm();
    let board_area = board.area().map_err(|e| e.to_string())?.value_nm2.max(0.0);
    let authored_zones = view.zones();
    let mut metrics = Vec::with_capacity(fill.zones.len());
    for zone_fill in &fill.zones {
        let authored = authored_zones.iter().find(|zone| zone.id == zone_fill.id);
        let priority = authored.map_or(0, |zone| zone.options.priority);
        let mut filled_area_nm2 = 0.0_f64;
        for island in &zone_fill.islands {
            filled_area_nm2 += island.region.area().map_err(|e| e.to_string())?.value_nm2.max(0.0);
        }
        let ref_area = reference_area_nm2(&board, board_bounds, board_area, authored)?;
        let coverage_percent = if ref_area > 0.0 && ref_area.is_finite() { ((filled_area_nm2 / ref_area) * 100.0).clamp(0.0, 100.0) } else { 0.0 };
        let stitching_vias = count_stitching_vias(view, zone_fill)?;
        metrics.push(ZoneMetrics {
            id: zone_fill.id,
            net: zone_fill.net,
            layer: zone_fill.layer,
            priority,
            islands: zone_fill.islands.len(),
            dropped: zone_fill.dropped,
            coverage_percent,
            stitching_vias,
        });
    }
    Ok(metrics)
}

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
