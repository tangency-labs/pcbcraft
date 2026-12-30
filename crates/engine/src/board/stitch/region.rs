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
use crate::{
    CommandError, Project, Session,
    board::{
        drc::{CheckJob, Kind, Report, Rules},
        fill::{Fill, Problem, ZoneFill, compute_incremental, diagnostics_for_fill_incremental, worker},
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
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

/// Place a grid of stitching vias where same-net zones on different layers overlap.
pub const STITCH_ZONES: &str = "pcb.stitch_zones";
/// The largest grid pitch accepted, in nanometers.
pub const MAX_STITCH_PITCH_NM: i64 = 100_000_000;
/// The most sites one request may place.
pub const MAX_STITCH_SITES: usize = 4096;
/// The most grid points one request may scan.
const MAX_GRID_POINTS: i64 = 1 << 20;
/// Upper bound on bisection passes when isolating a non-via-attributed DRC regression.
const MAX_REGRESSION_ISOLATION_PASSES: usize = 64;

/// Abort cooperative planning immediately once the host cancels this job.
fn check_cancel(canceled: &AtomicBool) -> Result<(), CommandError> {
    if canceled.load(Ordering::Acquire) { Err(CommandError::Unavailable("Stitch planning canceled".into())) } else { Ok(()) }
}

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

/// Read an optional positive integer parameter.
fn optional(params: &Value, name: &str) -> Result<Option<i64>, CommandError> {
    params.get(name).map(|value| value.as_i64().ok_or_else(|| CommandError::InvalidParams(format!("{name} must be an integer")))).transpose()
}

/// Findings that mean design checking could not verify the whole board.
fn incomplete_verification_error(report: &Report) -> Option<CommandError> {
    let kind = report.counts.iter().find_map(|(&kind, &count)| (count > 0 && kind.is_incomplete()).then_some(kind))?;
    let reason = match kind {
        Kind::ZoneFillUnavailable => "zone fill is unavailable",
        Kind::NetClassConflict => "the board has conflicting net-class rules",
        Kind::UnsupportedNetClasses => "the board has unsupported net-class rules",
        Kind::UnsupportedGeometry => "the board has unsupported geometry",
        Kind::UnconnectedUnavailable => "unrouted connections could not be checked",
        Kind::NoOutline => "the board has no closed outline",
        Kind::SilkscreenUnavailable => "silkscreen clearance could not be checked",
        Kind::MaskSliverUnavailable => "solder mask slivers could not be checked",
        Kind::ParallelRunUnavailable => "parallel run limits could not be checked",
        Kind::ViaCountUnavailable => "via counts could not be measured",
        Kind::DecouplingUnavailable => "decoupling ties could not be checked",
        Kind::MatchingGroupUnchecked => "matching group constraints could not be checked",
        _ => "design checking was incomplete",
    };
    Some(CommandError::Unavailable(format!("cannot verify stitching vias: {reason}")))
}

/// Baseline DRC summary used to detect any new board-level finding introduced by stitching,
/// even when the finding does not name a placed via UUID in `violation.items`.
struct BaselineSummary {
    counts: BTreeMap<Kind, usize>,
    unconnected_by_net: BTreeMap<Option<usize>, usize>,
    other_findings: BTreeMap<(Kind, Vec<String>), usize>,
}

impl BaselineSummary {
    /// Summarize a baseline DRC report by kind counts, per-net unconnected counts, and item-keyed
    /// counts for all other findings so later candidate reports can detect regressions.
    fn from_report(report: &Report) -> Self {
        let mut unconnected_by_net = BTreeMap::new();
        let mut other_findings = BTreeMap::new();
        for violation in &report.violations {
            if violation.kind == Kind::Unconnected {
                let net = violation.nets.first().map(|entry| entry.net);
                *unconnected_by_net.entry(net).or_insert(0) += 1;
            } else {
                *other_findings.entry((violation.kind, violation.items.clone())).or_insert(0) += 1;
            }
        }
        Self { counts: report.counts.clone(), unconnected_by_net, other_findings }
    }

    /// Return the first DRC kind that regressed relative to the pre-stitch board, if any.
    fn first_regression(&self, candidate: &Report) -> Option<Kind> {
        let mut candidate_unconnected: BTreeMap<Option<usize>, usize> = BTreeMap::new();
        let mut candidate_other: BTreeMap<(Kind, Vec<String>), usize> = BTreeMap::new();
        for violation in &candidate.violations {
            if violation.kind == Kind::Unconnected {
                let net = violation.nets.first().map(|entry| entry.net);
                *candidate_unconnected.entry(net).or_insert(0) += 1;
            } else {
                *candidate_other.entry((violation.kind, violation.items.clone())).or_insert(0) += 1;
            }
        }
        for (net, count) in candidate_unconnected {
            if count > self.unconnected_by_net.get(&net).copied().unwrap_or(0) {
                return Some(Kind::Unconnected);
            }
        }
        for ((kind, items), count) in candidate_other {
            if count > self.other_findings.get(&(kind, items)).copied().unwrap_or(0) {
                return Some(kind);
            }
        }
        for (&kind, &count) in &candidate.counts {
            if kind != Kind::Unconnected && count > self.counts.get(&kind).copied().unwrap_or(0) {
                return Some(kind);
            }
        }
        None
    }
}

type BrowserFillResult = Result<(Option<Arc<Fill>>, Vec<Problem>), String>;

/// One pending fill+diagnostics exchange for an isolated browser worker.
struct PendingBrowserFill {
    snapshot: Arc<Project>,
    target: BoardTarget,
    rules: Rules,
    source: Option<String>,
    response: Option<BrowserFillResult>,
}

type BrowserChannel = Arc<Mutex<Option<PendingBrowserFill>>>;

/// Obtain `(fill, diagnostics)` via an isolated browser worker or incremental, cancellable
/// in-process fill computation.
async fn compute_fill_and_diagnostics(
    snapshot: &Arc<Project>,
    target: BoardTarget,
    rules: Rules,
    canceled: &AtomicBool,
    browser: Option<&BrowserChannel>,
) -> Result<(Option<Arc<Fill>>, Vec<Problem>), CommandError> {
    check_cancel(canceled)?;
    if let Some(channel) = browser {
        {
            let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(PendingBrowserFill { snapshot: snapshot.clone(), target, rules, source: None, response: None });
        }
        loop {
            check_cancel(canceled)?;
            let ready = {
                let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if slot.as_ref().is_some_and(|pending| pending.response.is_some()) { slot.take().and_then(|pending| pending.response) } else { None }
            };
            if let Some(result) = ready {
                return result.map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")));
            }
            yield_unit().await;
        }
    }
    let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
    match compute_incremental(view, canceled, false).await {
        Ok(fill) => {
            let problems = diagnostics_for_fill_incremental(view, &fill, canceled)
                .await
                .map_err(|msg| CommandError::Unavailable(format!("cannot verify stitching vias: {msg}")))?;
            Ok((Some(fill), problems))
        }
        Err(msg) => {
            check_cancel(canceled)?;
            Err(CommandError::Unavailable(format!("cannot verify stitching vias: zone fill failed: {msg}")))
        }
    }
}

/// Run an incremental, cancellable `CheckJob` on an immutable snapshot with precomputed fill.
async fn run_check_incremental(
    snapshot: Arc<Project>,
    target: BoardTarget,
    effective: crate::board::rules::Effective,
    fill: Option<Arc<Fill>>,
    problems: Vec<Problem>,
    canceled: &AtomicBool,
) -> Result<Report, CommandError> {
    let mut job = CheckJob::for_snapshot_with_fill(snapshot, target, effective, fill, problems);
    while !job.step(1) {
        check_cancel(canceled)?;
        yield_unit().await;
    }
    check_cancel(canceled)?;
    job.take_report().ok_or_else(|| CommandError::Unavailable("Design check returned no report".into()))
}

/// Evaluate one trial set of stitching vias on a private project clone.
async fn evaluate_candidate(
    project: &Project,
    target: BoardTarget,
    effective: &crate::board::rules::Effective,
    vias_to_add: &[Via],
    canceled: &AtomicBool,
    browser: Option<&BrowserChannel>,
) -> Result<(Project, Report), CommandError> {
    yield_unit().await;
    check_cancel(canceled)?;
    let mut next = project.clone();
    // A trial fill must not replace the live board's source-keyed cache during preview.
    next.board_fill = Arc::default();
    let mut vias = project.board.vias.clone();
    vias.extend(vias_to_add.iter().cloned());
    vias.sort_by_key(|via| via.id);
    Arc::make_mut(&mut next.board).vias = vias;
    let next_arc = Arc::new(next);
    let (fill, problems) = compute_fill_and_diagnostics(&next_arc, target, effective.values, canceled, browser).await?;
    let report = run_check_incremental(next_arc.clone(), target, effective.clone(), fill, problems, canceled).await?;
    if let Some(error) = incomplete_verification_error(&report) {
        return Err(error);
    }
    let next = Arc::try_unwrap(next_arc).unwrap_or_else(|shared| (*shared).clone());
    Ok((next, report))
}

/// Collect every placed via UUID named in any violation of `report`.
fn flagged_vias(report: &Report, placed: &BTreeMap<Uuid, Via>) -> BTreeMap<Uuid, Kind> {
    let mut flagged = BTreeMap::new();
    for violation in &report.violations {
        for item in &violation.items {
            if let Some(id) = Uuid::parse_str(item).ok().filter(|id| placed.contains_key(id)) {
                flagged.entry(id).or_insert(violation.kind);
            }
        }
    }
    flagged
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

type Prepared = Result<(Option<Project>, Value), CommandError>;

/// An unfinished request owns only an immutable source; cancellation stops kernel work and
/// drops the private calculation without changing the open board.
pub(crate) struct Planner {
    work: Pin<Box<dyn Future<Output = Prepared> + Send>>,
    completed: usize,
    canceled: Arc<AtomicBool>,
    browser: Option<BrowserChannel>,
}

impl Planner {
    /// Isolate planar fills only when the driver can service browser worker requests.
    pub(crate) fn with_browser_isolation(
        project: Arc<Project>,
        target: BoardTarget,
        params: Arc<Value>,
        canceled: Arc<AtomicBool>,
        use_browser_worker: bool,
    ) -> Self {
        let browser = use_browser_worker.then(|| Arc::new(Mutex::new(None)));
        let work_canceled = canceled.clone();
        let work_browser = browser.clone();
        Self { work: Box::pin(async move { prepare(project, target, &params, work_canceled, work_browser).await }), completed: 0, canceled, browser }
    }

    /// True while the planner is paused awaiting an isolated browser worker's fill response.
    fn waiting_for_browser(&self) -> bool {
        self.browser
            .as_ref()
            .is_some_and(|channel| channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().is_some_and(|p| p.response.is_none()))
    }

    /// Consume at most `budget` bounded work units, retaining planner state between polls.
    pub(crate) fn step(&mut self, budget: usize) -> Option<Prepared> {
        if self.canceled.load(Ordering::Acquire) {
            return Some(Err(CommandError::Unavailable("Stitch planning canceled".into())));
        }
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if self.canceled.load(Ordering::Acquire) {
                return Some(Err(CommandError::Unavailable("Stitch planning canceled".into())));
            }
            if self.waiting_for_browser() {
                return None;
            }
            match self.work.as_mut().poll(&mut cx) {
                Poll::Ready(value) => return Some(value),
                Poll::Pending => {
                    self.completed = self.completed.saturating_add(1);
                    if self.waiting_for_browser() {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// Logical progress counter for host progress reporting.
    pub(crate) fn completed(&self) -> usize {
        self.completed
    }

    /// Encode the currently parked fill+diagnostics request for an isolated browser worker.
    pub(crate) fn next_browser_fill_request(&mut self) -> Option<String> {
        let channel = self.browser.as_ref()?;
        let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = slot.as_mut()?;
        if pending.source.is_some() || pending.response.is_some() {
            return None;
        }
        match worker::encode_snapshot_request(&pending.snapshot, pending.target, Some(pending.rules)) {
            Ok((source, payload)) => {
                pending.source = Some(source);
                Some(payload)
            }
            Err(error) => {
                pending.response = Some(Err(error));
                None
            }
        }
    }

    /// Validate and store the isolated browser worker's fill+diagnostics response.
    pub(crate) fn accept_browser_fill(&mut self, response: &str) -> Result<(), String> {
        let channel = self.browser.as_ref().ok_or("No isolated stitch fill work was requested.")?;
        let mut slot = channel.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = slot.as_mut().ok_or("No isolated stitch fill work was requested.")?;
        let expected = pending.source.as_deref().ok_or("Stitch fill request was not issued.")?;
        let decoded = worker::decode_snapshot_response(&pending.snapshot, pending.target, expected, response, Some(&self.canceled))?;
        pending.response = Some(Ok(decoded));
        Ok(())
    }
}

/// Collect candidates against one captured board's filled copper and validate each surviving
/// batch incrementally with its own geometry and baseline-regression comparison.
async fn prepare(project: Arc<Project>, target: BoardTarget, params: &Value, canceled: Arc<AtomicBool>, browser: Option<BrowserChannel>) -> Prepared {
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
    if project.board.vias.len() + free.len() > super::super::track::MAX_VIAS {
        return Err(CommandError::CapExceeded(format!("a board can hold at most {} vias", super::super::track::MAX_VIAS)));
    }

    let mut placed = BTreeMap::new();
    for at in free {
        let id = crate::fresh_id()?;
        placed.insert(
            id,
            Via {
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
            },
        );
    }

    // Verify the baseline board first so incomplete/truncated boards fail closed even when no
    // free candidate sites exist, and capture baseline findings to guard against non-via
    // regressions.
    let baseline_report =
        run_check_incremental(project.clone(), target, effective.clone(), Some(baseline_fill), baseline_problems, &canceled).await?;
    if let Some(error) = incomplete_verification_error(&baseline_report) {
        return Err(error);
    }
    if baseline_report.violations.len() < baseline_report.total {
        return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
    }

    let mut skipped = Vec::new();
    let mut next = if placed.is_empty() {
        (*project).clone()
    } else {
        let baseline_summary = BaselineSummary::from_report(&baseline_report);

        loop {
            if placed.is_empty() {
                break (*project).clone();
            }
            let trial_vias: Vec<_> = placed.values().cloned().collect();
            let (candidate_project, report) = evaluate_candidate(&project, target, &effective, &trial_vias, &canceled, browser.as_ref()).await?;
            let flagged = flagged_vias(&report, &placed);
            if !flagged.is_empty() {
                for (id, kind) in flagged {
                    if let Some(via) = placed.remove(&id) {
                        skipped.push((via.at, kind));
                    }
                }
                continue;
            }
            if report.violations.len() < report.total {
                return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
            }
            let Some(regression) = baseline_summary.first_regression(&report) else {
                break candidate_project;
            };
            // A non-via-attributed finding regressed (e.g. ZoneDisconnected or Unconnected).
            // Isolate offending vias by greedy bisection while keeping `accepted` regression-free.
            if placed.len() == 1 {
                if let Some((_, via)) = placed.pop_first() {
                    skipped.push((via.at, regression));
                }
                break (*project).clone();
            }
            let mut ordered: Vec<_> = placed.into_values().collect();
            ordered.sort_by_key(|via| (via.at.y_nm, via.at.x_nm));
            let mid = ordered.len() / 2;
            let right = ordered.split_off(mid);
            let mut pending_chunks = vec![right, ordered];
            let mut accepted: BTreeMap<Uuid, Via> = BTreeMap::new();
            let mut accepted_project = (*project).clone();
            let mut isolation_passes = 0usize;
            while let Some(mut chunk) = pending_chunks.pop() {
                if chunk.is_empty() {
                    continue;
                }
                isolation_passes += 1;
                if isolation_passes > MAX_REGRESSION_ISOLATION_PASSES {
                    return Err(CommandError::Unavailable("too many passes needed to isolate stitching regressions".into()));
                }
                let mut combined = Vec::with_capacity(accepted.len() + chunk.len());
                combined.extend(accepted.values().cloned());
                combined.extend(chunk.iter().cloned());
                let (trial_project, trial_report) = evaluate_candidate(&project, target, &effective, &combined, &canceled, browser.as_ref()).await?;
                let chunk_map: BTreeMap<Uuid, Via> = chunk.iter().cloned().map(|v| (v.id, v)).collect();
                let chunk_flagged = flagged_vias(&trial_report, &chunk_map);
                if !chunk_flagged.is_empty() {
                    chunk.retain(|via| {
                        if let Some(&kind) = chunk_flagged.get(&via.id) {
                            skipped.push((via.at, kind));
                            false
                        } else {
                            true
                        }
                    });
                    if !chunk.is_empty() {
                        pending_chunks.push(chunk);
                    }
                    continue;
                }
                if trial_report.violations.len() < trial_report.total {
                    return Err(CommandError::Unavailable("the board has too many design findings to verify stitching vias".into()));
                }
                if let Some(kind) = baseline_summary.first_regression(&trial_report) {
                    if chunk.len() == 1 {
                        skipped.push((chunk[0].at, kind));
                    } else {
                        let split = chunk.len() / 2;
                        let right_half = chunk.split_off(split);
                        pending_chunks.push(right_half);
                        pending_chunks.push(chunk);
                    }
                } else {
                    for via in chunk {
                        accepted.insert(via.id, via);
                    }
                    accepted_project = trial_project;
                }
            }
            placed = accepted;
            break accepted_project;
        }
    };

    let dry_run = params["dry_run"].as_bool().unwrap_or(false);
    // Keep the live session's shared fill cache and memo when committing (only trials are isolated).
    next.board_fill = project.board_fill.clone();
    // Report in scan order, independent of the random IDs or the DRC pass that found each site.
    skipped.sort_by_key(|(at, _)| (at.y_nm, at.x_nm));
    let skipped: Vec<_> = skipped.into_iter().map(|(at, rule)| json!({"at": at, "rule": rule})).collect();
    let mut vias: Vec<_> = placed.values().collect();
    vias.sort_by_key(|via| (via.at.y_nm, via.at.x_nm));
    // Trial IDs identify vias during DRC, but only committed vias have public IDs.
    let vias: Vec<_> = vias.into_iter().map(|via| if dry_run { json!({"at": via.at}) } else { json!({"id": via.id, "at": via.at}) }).collect();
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
