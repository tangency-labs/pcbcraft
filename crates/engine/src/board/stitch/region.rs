//! Region stitching: a grid of same-net vias placed only where two or more zones share
//! retained filled copper.
//!
//! Candidate sites come from a regular grid over the zones' common filled copper; a site
//! counts only when the whole via disk lies inside every addressed zone's retained fill.
//! Each placed via carries the zones' net and the caller's stitch group. An incremental,
//! cancellable design check verifies both the baseline board and each surviving batch:
//! incomplete checks fail closed, any via named in a finding is skipped with that rule,
//! and any new board-level regression (such as disconnecting a zone or breaking a net) is
//! isolated so placed vias never add a design-check finding.
use super::verify::{BrowserChannel, Prepared, check_cancel, compute_fill_and_diagnostics, optional, verify_vias};
pub(crate) use super::verify::{MAX_STITCH_PITCH_NM, MAX_STITCH_SITES};
use crate::{
    CommandError, Project, Session,
    board::{
        fill::{ZoneFill, diagnostics_for_fill_incremental},
        track::{Via, preparation::CopperEditJob},
        view::BoardTarget,
        work::yield_unit,
    },
    nets::NetAddress,
    schematic::Point,
};
use pcbcraft_geometry::planar::{Boundary, Edge, Operation, Regions};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::TAU,
    sync::{Arc, atomic::AtomicBool},
};
use uuid::Uuid;

/// Place a grid of stitching vias where same-net zones on different layers overlap.
pub const STITCH_ZONES: &str = "pcb.stitch_zones";
/// The most grid points one request may scan.
const MAX_GRID_POINTS: i64 = 1 << 20;

/// Extracted boundary cache for one retained filled island.
struct PreparedIsland<'a> {
    region: &'a Regions,
    bounds: [f64; 4],
    boundaries: Option<Vec<Boundary>>,
}

/// Extracted retained copper for one addressed zone.
struct PreparedZone<'a> {
    bounds: [f64; 4],
    islands: Vec<PreparedIsland<'a>>,
}

/// Start point of a boundary edge in board nanometres.
fn edge_start(edge: Edge) -> [f64; 2] {
    match edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    }
}

/// Shortest Euclidean distance from `(x, y)` to one straight or circular boundary edge.
fn boundary_edge_distance(x: f64, y: f64, edge: Edge, end_nm: [f64; 2]) -> f64 {
    match edge {
        Edge::Line { start_nm: [ax, ay] } => {
            let (dx, dy) = (end_nm[0] - ax, end_nm[1] - ay);
            let length = dx * dx + dy * dy;
            let t = if length > 0.0 { (((x - ax) * dx + (y - ay) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
            (x - ax - t * dx).hypot(y - ay - t * dy)
        }
        Edge::Arc { start_nm: [sx, sy], center_nm: [cx, cy], radius_nm, sweep_rad } => {
            let (dx, dy) = (x - cx, y - cy);
            let dist = dx.hypot(dy);
            if sweep_rad.abs() >= TAU - 1e-9 {
                return (dist - radius_nm).abs();
            }
            if dist == 0.0 {
                return radius_nm;
            }
            let start_angle = (sy - cy).atan2(sx - cx);
            let angle = dy.atan2(dx);
            let on_arc = if sweep_rad >= 0.0 {
                (angle - start_angle).rem_euclid(TAU) <= sweep_rad
            } else {
                (start_angle - angle).rem_euclid(TAU) <= -sweep_rad
            };
            if on_arc { (dist - radius_nm).abs() } else { (x - sx).hypot(y - sy).min((x - end_nm[0]).hypot(y - end_nm[1])) }
        }
    }
}

/// True when the closed disk centered at `at` with `diameter_nm` lies wholly inside one retained island.
fn island_covers_disk(island: &PreparedIsland<'_>, at: Point, diameter_nm: i64) -> Result<bool, CommandError> {
    let (x, y, r) = (at.x_nm as f64, at.y_nm as f64, diameter_nm as f64 / 2.0);
    let [min_x, min_y, max_x, max_y] = island.bounds;
    if x - r < min_x - 1.0 || x + r > max_x + 1.0 || y - r < min_y - 1.0 || y + r > max_y + 1.0 {
        return Ok(false);
    }
    if island.region.contains([at.x_nm, at.y_nm]).map_err(|e| CommandError::Unavailable(e.to_string()))? != Some(true) {
        return Ok(false);
    }
    if let Some(boundaries) = &island.boundaries {
        for boundary in boundaries {
            for contour in std::iter::once(&boundary.outer).chain(&boundary.holes) {
                for (i, &edge) in contour.iter().enumerate() {
                    let end = edge_start(contour[(i + 1) % contour.len()]);
                    if boundary_edge_distance(x, y, edge, end) < r {
                        return Ok(false);
                    }
                }
            }
        }
        return Ok(true);
    }
    // Free-form curve fallback: test the exact planar difference.
    let disk = Regions::circle([at.x_nm, at.y_nm], diameter_nm).map_err(|e| CommandError::Unavailable(e.to_string()))?;
    let outside = disk.boolean(island.region, Operation::Difference).map_err(|e| CommandError::Unavailable(e.to_string()))?;
    Ok(outside.is_empty())
}

/// True when the whole via disk lies inside some retained filled island of `zone`.
fn zone_covers_disk(zone: &PreparedZone<'_>, at: Point, diameter_nm: i64) -> Result<bool, CommandError> {
    for island in &zone.islands {
        if island_covers_disk(island, at, diameter_nm)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Grid sites whose disk of `diameter_nm` lies inside every zone's retained filled copper,
/// row by row from the lower-left corner of the zones' common filled bounding box.
async fn overlap_sites(zones: &[&ZoneFill], pitch_nm: i64, diameter_nm: i64, canceled: &AtomicBool) -> Result<Vec<Point>, CommandError> {
    let mut prepared = Vec::with_capacity(zones.len());
    for zone in zones {
        if zone.islands.is_empty() {
            return Ok(Vec::new());
        }
        let mut islands = Vec::with_capacity(zone.islands.len());
        let mut z_bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for island in &zone.islands {
            yield_unit().await;
            check_cancel(canceled)?;
            let Some(bounds) = island.region.bounds_nm() else {
                continue;
            };
            z_bounds[0] = z_bounds[0].min(bounds[0]);
            z_bounds[1] = z_bounds[1].min(bounds[1]);
            z_bounds[2] = z_bounds[2].max(bounds[2]);
            z_bounds[3] = z_bounds[3].max(bounds[3]);
            islands.push(PreparedIsland { region: &island.region, bounds, boundaries: island.region.boundaries().ok() });
        }
        if islands.is_empty() {
            return Ok(Vec::new());
        }
        prepared.push(PreparedZone { bounds: z_bounds, islands });
    }
    let min_x = prepared.iter().map(|z| z.bounds[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = prepared.iter().map(|z| z.bounds[1]).fold(f64::NEG_INFINITY, f64::max);
    let max_x = prepared.iter().map(|z| z.bounds[2]).fold(f64::INFINITY, f64::min);
    let max_y = prepared.iter().map(|z| z.bounds[3]).fold(f64::INFINITY, f64::min);
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return Ok(Vec::new());
    }
    let radius_nm = diameter_nm / 2 + diameter_nm % 2;
    let (x0, y0) = ((min_x.ceil() as i64).saturating_add(radius_nm), (min_y.ceil() as i64).saturating_add(radius_nm));
    let (x1, y1) = ((max_x.floor() as i64).saturating_sub(radius_nm), (max_y.floor() as i64).saturating_sub(radius_nm));
    if x1 < x0 || y1 < y0 {
        return Ok(Vec::new());
    }
    let (columns, rows) = ((x1 - x0) / pitch_nm + 1, (y1 - y0) / pitch_nm + 1);
    if columns.saturating_mul(rows) > MAX_GRID_POINTS {
        return Err(CommandError::CapExceeded(format!("the overlap holds more than {MAX_GRID_POINTS} grid points at this pitch")));
    }
    let mut sites = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            yield_unit().await;
            check_cancel(canceled)?;
            let at = Point { x_nm: x0 + column * pitch_nm, y_nm: y0 + row * pitch_nm };
            let mut inside_all = true;
            for zone in &prepared {
                if !zone_covers_disk(zone, at, diameter_nm)? {
                    inside_all = false;
                    break;
                }
            }
            if inside_all {
                if sites.len() == MAX_STITCH_SITES {
                    return Err(CommandError::CapExceeded(format!("the overlap holds more than {MAX_STITCH_SITES} sites at this pitch")));
                }
                sites.push(at);
            }
        }
    }
    Ok(sites)
}

impl Session {
    fn synchronous_stitch_job(&self, params: &Value) -> Result<CopperEditJob, CommandError> {
        // Synchronous dispatch cannot service a browser worker, even when compiled for the web.
        Ok(self.prepare_copper_edit(STITCH_ZONES, params)?.with_browser_fill(false))
    }

    /// Place stitching vias in the overlap of the addressed same-net zones in one undo step,
    /// or report them without editing when `dry_run` is true. Sites whose via would take part
    /// in any design-check finding are skipped with the finding's rule. A request that places
    /// nothing leaves the revision and history alone.
    pub(crate) fn stitch_zones(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.synchronous_stitch_job(params)?;
        while !job.step(128) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Stitch planning returned no candidate".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Stitch planning returned no report".into()))
    }
}

/// Collect candidates against one captured board's filled copper and validate each surviving
/// batch incrementally with its own geometry and baseline-regression comparison.
pub(super) async fn prepare(
    project: Arc<Project>,
    target: BoardTarget,
    params: &Value,
    canceled: Arc<AtomicBool>,
    browser: Option<BrowserChannel>,
) -> Prepared {
    check_cancel(&canceled)?;
    let ids: Vec<Uuid> = serde_json::from_value(params["zones"].clone()).map_err(|error| CommandError::InvalidParams(format!("zones: {error}")))?;
    let unique: BTreeSet<Uuid> = ids.iter().copied().collect();
    if unique.len() < 2 || unique.len() != ids.len() {
        return Err(CommandError::InvalidParams("choose at least two distinct zones".into()));
    }
    let by_id: BTreeMap<_, _> = project.board.zones.iter().map(|zone| (zone.id, zone)).collect();
    let zones = unique
        .iter()
        .map(|id| by_id.get(id).copied().ok_or_else(|| CommandError::NotFound(format!("unknown zone {id}"))))
        .collect::<Result<Vec<_>, _>>()?;
    let net = zones[0].net;
    if zones.iter().any(|zone| zone.net != net) {
        return Err(CommandError::InvalidParams("stitched zones must share one net".into()));
    }
    if zones.iter().flat_map(|zone| zone.layers.iter().copied()).collect::<BTreeSet<_>>().len() < 2 {
        return Err(CommandError::InvalidParams("stitched zones must lie on at least two copper layers".into()));
    }
    let address = NetAddress { project: project.id, scope: project.net_scope(), net };
    if project.via_net_state(address) != "active" {
        return Err(CommandError::InvalidParams("the zones' net is not active; resolve it before stitching".into()));
    }
    let group = params["group"]
        .as_str()
        .and_then(|text| Uuid::parse_str(text).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams("group must be a non-nil UUID".into()))?;
    let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    if !view.zone_fill_enabled() {
        return Err(CommandError::Unavailable("Pour copper before stitching zones".into()));
    }
    let effective = view.effective_rules();
    let values = effective.values;
    let diameter_nm = optional(params, "via_diameter_nm")?.unwrap_or(values.preferred_via_diameter_nm);
    let drill_nm = optional(params, "via_drill_nm")?.unwrap_or(values.preferred_via_drill_nm);
    if drill_nm <= 0 || drill_nm >= diameter_nm {
        return Err(CommandError::InvalidParams("the via drill must be positive and smaller than its diameter".into()));
    }
    let pitch_nm = optional(params, "pitch_nm")?.ok_or_else(|| CommandError::InvalidParams("pitch_nm is required".into()))?;
    if pitch_nm <= diameter_nm || pitch_nm > MAX_STITCH_PITCH_NM {
        return Err(CommandError::InvalidParams(format!(
            "pitch_nm must exceed the via diameter so stitched vias stay apart, up to {MAX_STITCH_PITCH_NM}"
        )));
    }

    // Obtain baseline retained copper fill (reuse ready cache when present, else compute).
    let (baseline_fill, baseline_problems) = match view.filled_zones() {
        Some(Ok(fill)) => {
            let problems = diagnostics_for_fill_incremental(view, &fill, &canceled)
                .await
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
            (fill, problems)
        }
        Some(Err(msg)) => return Err(CommandError::Unavailable(format!("cannot verify stitching vias: zone fill is unavailable: {msg}"))),
        None => {
            let (fill, problems) = compute_fill_and_diagnostics(&project, target, values, &canceled, browser.as_ref()).await?;
            let Some(fill) = fill else {
                let detail = problems.first().map(|p| p.message.as_str()).unwrap_or("zone fill is unavailable");
                return Err(CommandError::Unavailable(format!("cannot verify stitching vias: {detail}")));
            };
            (fill, problems)
        }
    };

    let mut zone_fills = Vec::new();
    for zone in &zones {
        for &layer in &zone.layers {
            let filled =
                baseline_fill.zones.iter().find(|entry| entry.id == zone.id && entry.layer == layer).ok_or_else(|| {
                    CommandError::Unavailable(format!("cannot verify stitching vias: zone fill is unavailable for zone {}", zone.id))
                })?;
            zone_fills.push(filled);
        }
    }

    let sites = overlap_sites(&zone_fills, pitch_nm, diameter_nm, &canceled).await?;
    let occupied: BTreeSet<_> = project.board.vias.iter().map(|via| (via.at.x_nm, via.at.y_nm)).collect();
    let free: Vec<_> = sites.iter().copied().filter(|at| !occupied.contains(&(at.x_nm, at.y_nm))).collect();
    crate::limits::check("vias", super::super::track::MAX_VIAS, project.board.vias.len().saturating_add(free.len()))
        .map_err(CommandError::CapExceeded)?;

    let mut candidates = Vec::with_capacity(free.len());
    for at in free {
        let id = crate::fresh_id()?;
        candidates.push(Via {
            id,
            net_assignment: Some(address),
            locked: false,
            stitch_group: Some(group),
            protection: None,
            at,
            diameter_nm,
            drill_nm,
            span: None,
            test_points: Default::default(),
        });
    }

    let (mut next, placed, skipped) =
        verify_vias(&project, target, &effective, Some(baseline_fill), baseline_problems, candidates, &canceled, browser.as_ref()).await?;

    let dry_run = params["dry_run"].as_bool().unwrap_or(false);
    // Keep the live session's shared fill cache and memo when committing (only trials are isolated).
    next.board_fill = project.board_fill.clone();
    // Report in scan order, independent of the random IDs or the DRC pass that found each site.
    let skipped: Vec<_> = skipped.into_iter().map(|(at, rule)| json!({"at": at, "rule": rule})).collect();
    // Trial IDs identify vias during DRC, but only committed vias have public IDs.
    let vias: Vec<_> = placed.iter().map(|via| if dry_run { json!({"at": via.at}) } else { json!({"id": via.id, "at": via.at}) }).collect();
    let report = json!({
        "board": target.board,
        "dry_run": dry_run,
        "group": group,
        "net": net,
        "zones": unique,
        "sites": sites.len(),
        "occupied": sites.len() - placed.len() - skipped.len(),
        "placed": placed.len(),
        "vias": vias,
        "skipped": skipped,
    });
    // Return the non-empty candidate on dry runs too so shared finalization enforces the same
    // relation and document-size checks before `CopperEditJob` drops the preview candidate.
    Ok(((!placed.is_empty()).then_some(next), json!({"stitching": report})))
}

#[cfg(test)]
mod tests;
