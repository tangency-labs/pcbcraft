//! Width planning at fixed centerlines, using the same physical contours and rule resolution as routing.
use super::{
    MAX_WIDTH_NM, MIN_WIDTH_NM, RETRACE_REPORT_MAX_BYTES, Track,
    design_gate::{DesignGate, NewFinding},
    fanout::Drills,
    host_fill::HostFill,
    locks::protect_locked,
    merge::report_fits,
};
use crate::{
    CommandError, Project, Session,
    board::{
        clearance::{ClearanceQuery, ObjectKind, ObstacleId, Overlay},
        drc::{Kind, LongRuns, Outline, RunId, long_runs, worse_runs},
        footprint_rule_area::Restriction,
        geometry::Contour,
        view::{BoardTarget, BoardView},
        work::{Source, yield_unit},
        zones::Zone,
    },
    schematic::Point,
};
use pcbcraft_geometry::planar::{Edge, Regions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::{PI, TAU},
    future::Future,
    pin::Pin,
    sync::{Arc, atomic::AtomicBool},
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

pub(crate) const MAX_SELECTION: usize = 512;
const MAX_STEPS: usize = 16;
const MAX_LAYERS: usize = 32;
const MAX_LAND_DIRECTIONS: usize = 64;
/// Planning passes that may lower a width in steps for a whole-board rule. A later one holds the
/// track at its original width, so planning always ends.
const MAX_LIMIT_PASSES: usize = 16;
/// Planning rounds of a partial fit, each starting from the widths the last one accepted.
const MAX_PARTIAL_ROUNDS: usize = 16;

/// Why a track stopped short of its next width, with the obstacle or land that blocked it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Stop {
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocker: Option<String>,
}

impl Stop {
    /// Build a stop with an optional blocker name (obstacle UUID or land name).
    fn new(reason: &'static str, blocker: Option<&str>) -> Self {
        Self { reason, blocker: blocker.map(str::to_owned) }
    }
}

/// Original physical attachments that must still exist, plus the smallest joined land.
/// Mechanical openings constrain clearance but are never electrical attachments.
struct Contacts {
    sources: Vec<usize>,
    land_cap: Option<(i64, String)>,
}

impl Contacts {
    /// Record every non-mechanical copper object touching `track`'s current contour, and the
    /// narrowest joined pad or via land as the widening cap.
    fn capture(query: &ClearanceQuery, source: usize, track: &Track) -> Result<Self, CommandError> {
        let own = &query.objects()[source];
        let mut contacts = Self { sources: Vec::new(), land_cap: None };
        for other in query.candidates(&own.contour, &[track.layer])? {
            let part = &query.objects()[other];
            if other == source || part.mechanical || !own.contour.touches(&part.contour) {
                continue;
            }
            contacts.sources.push(other);
            if matches!(part.kind, ObjectKind::Pad | ObjectKind::Via) {
                let width_nm = land_width_nm(&part.contour);
                if contacts.land_cap.as_ref().is_none_or(|(width, _)| width_nm < *width) {
                    contacts.land_cap = Some((width_nm, part.name.clone()));
                }
            }
        }
        contacts.sources.sort_unstable();
        Ok(contacts)
    }
}

/// Minimum copper breadth of a joined pad or via land in nanometres. Compact-core pads and vias
/// read their exact core sides plus expansion radius; polygon pads use rotating calipers on their
/// integer convex hull plus stroke; analytic regions measure their exact line/arc outer loops.
fn land_width_nm(contour: &Contour) -> i64 {
    if let Some([a, b, _, d]) = contour.compact_core() {
        let length = |a: Point, b: Point| ((a.x_nm - b.x_nm) as f64).hypot((a.y_nm - b.y_nm) as f64);
        return (length(a, b).min(length(a, d)) + 2. * contour.radius).floor() as i64;
    }
    if let Some(regions) = contour.resolved_regions() {
        return regions_width_nm(regions);
    }
    polygon_width_nm(contour.vertices(), contour.radius)
}

/// Minimum directional breadth of a polygon contour (its convex hull width plus `2 * radius`),
/// invariant to rotation. Uses exact integer cross products for hull construction and calipers.
fn polygon_width_nm(points: &[Point], radius: f64) -> i64 {
    let mut pts = points.to_vec();
    pts.sort_unstable_by_key(|p| (p.x_nm, p.y_nm));
    pts.dedup();
    if pts.len() < 3 {
        return (2. * radius).max(0.).floor() as i64;
    }
    let cross = |o: Point, a: Point, b: Point| {
        i128::from(a.x_nm - o.x_nm) * i128::from(b.y_nm - o.y_nm) - i128::from(a.y_nm - o.y_nm) * i128::from(b.x_nm - o.x_nm)
    };
    let mut lower: Vec<Point> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<Point> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    let hull = lower;
    let count = hull.len();
    if count < 3 {
        return (2. * radius).max(0.).floor() as i64;
    }
    let mut k = 1;
    let mut steps = 0;
    let mut min_span = f64::INFINITY;
    for i in 0..count {
        let (a, b) = (hull[i], hull[(i + 1) % count]);
        while steps < 2 * count && cross(a, b, hull[(k + 1) % count]) > cross(a, b, hull[k]) {
            k = (k + 1) % count;
            steps += 1;
        }
        let edge_len = ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64);
        if edge_len > 0. {
            min_span = min_span.min(cross(a, b, hull[k]) as f64 / edge_len);
        }
    }
    let core = if min_span.is_finite() { min_span.max(0.) } else { 0. };
    (core + 2. * radius + 1e-6).floor() as i64
}

/// Minimum directional breadth of analytic copper regions across cardinal axes, distinct straight
/// edge normals, and arc-center chord normals (bounded by [`MAX_LAND_DIRECTIONS`]).
fn regions_width_nm(regions: &Regions) -> i64 {
    let Ok(boundaries) = regions.boundaries() else {
        return regions.bounds_nm().map_or(0, |[left, top, right, bottom]| (right - left).min(bottom - top).max(0.).floor() as i64);
    };
    let loops: Vec<&[Edge]> = boundaries.iter().map(|boundary| boundary.outer.as_slice()).filter(|outer| !outer.is_empty()).collect();
    let Some(first) = loops.first().and_then(|outer| outer.first()) else { return 0 };
    let origin = match *first {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    };
    let mut directions = vec![[1., 0.], [0., 1.]];
    let mut push_normal = |dx: f64, dy: f64| {
        if directions.len() >= MAX_LAND_DIRECTIONS {
            return;
        }
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            return;
        }
        let (mut ux, mut uy) = (-dy / len, dx / len);
        if ux < -1e-9 || (ux.abs() <= 1e-9 && uy < 0.) {
            (ux, uy) = (-ux, -uy);
        }
        if !directions.iter().any(|&[ax, ay]| (ax - ux).abs() <= 1e-6 && (ay - uy).abs() <= 1e-6) {
            directions.push([ux, uy]);
        }
    };
    for &outer in &loops {
        for (i, edge) in outer.iter().enumerate() {
            if let Edge::Line { start_nm: a } = *edge {
                let b = match outer[(i + 1) % outer.len()] {
                    Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
                };
                push_normal(b[0] - a[0], b[1] - a[1]);
            }
        }
    }
    for &outer in &loops {
        let mut prev_center: Option<[f64; 2]> = None;
        for edge in outer {
            if let Edge::Arc { center_nm, .. } = *edge {
                if let Some(prev) = prev_center {
                    push_normal(center_nm[0] - prev[0], center_nm[1] - prev[1]);
                }
                prev_center = Some(center_nm);
            }
        }
    }
    let mut min_span = f64::INFINITY;
    for [ux, uy] in directions {
        let theta = uy.atan2(ux);
        let opposite = theta + PI;
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &outer in &loops {
            for edge in outer {
                let start = match *edge {
                    Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
                };
                let proj = (start[0] - origin[0]) * ux + (start[1] - origin[1]) * uy;
                lo = lo.min(proj);
                hi = hi.max(proj);
                if let Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } = *edge {
                    let start_angle = (start_nm[1] - center_nm[1]).atan2(start_nm[0] - center_nm[0]);
                    let on_arc = |angle: f64| {
                        let delta = ((angle - start_angle) * sweep_rad.signum()).rem_euclid(TAU);
                        delta <= sweep_rad.abs() + 1e-9 || delta >= TAU - 1e-9
                    };
                    let center = (center_nm[0] - origin[0]) * ux + (center_nm[1] - origin[1]) * uy;
                    if on_arc(theta) {
                        hi = hi.max(center + radius_nm);
                    }
                    if on_arc(opposite) {
                        lo = lo.min(center - radius_nm);
                    }
                }
            }
        }
        if hi >= lo {
            min_span = min_span.min(hi - lo);
        }
    }
    if min_span.is_finite() { (min_span.max(0.) + 1e-6).floor() as i64 } else { 0 }
}

/// What surrounds the copper on the board, apart from the overlay's own objects.
struct Surroundings<'q> {
    query: &'q ClearanceQuery,
    outline: Outline,
    /// Drilled holes, when the board has a hole spacing rule.
    drills: Option<Drills>,
}

/// Test a trial contour against the already accepted widths. At fixed centerline, increasing
/// width cannot improve spacing or outline clearance, so those checks can be binary searched.
/// Existing contacts are checked separately; a separation cannot be excused by a smaller width.
struct Probe<'a, 'q> {
    overlay: &'a Overlay<'q>,
    around: &'a Surroundings<'q>,
    source: usize,
    track: &'a Track,
    edge_nm: i64,
}

impl Probe<'_, '_> {
    /// The track's capsule at `width_nm` on its fixed centerline.
    fn contour(&self, width_nm: i64) -> Contour {
        Contour::capsule(self.track.start, self.track.end, width_nm as f64 / 2.)
    }

    /// The first outline, rule area, clearance or hole spacing stop at `width_nm` against the
    /// current overlay, or `None` when the width is legal. Original contacts excuse touching and spacing only.
    fn clearance(&self, width_nm: i64, contacts: &Contacts) -> Result<Option<Stop>, CommandError> {
        let contour = self.contour(width_nm);
        if !self.around.outline.allows_copper(&contour, self.edge_nm) {
            return Ok(Some(Stop::new("outline", None)));
        }
        let checks = self.overlay.probe(&contour, &[self.track.layer], Some(ObstacleId::Source(self.source)))?;
        let source =
            self.overlay.object(ObstacleId::Source(self.source)).ok_or_else(|| CommandError::Unavailable("Track contour unavailable.".into()))?;
        if let Some(area) = checks.authority.restricted_area(&contour, &[self.track.layer], Restriction::Tracks, &source.intended_nets)? {
            return Ok(Some(Stop::new("rule_area", Some(&area))));
        }
        for check in checks.decisions {
            let Some(other) = self.overlay.object(check.obstacle) else { continue };
            let attached = matches!(check.obstacle, ObstacleId::Source(index) if contacts.sources.binary_search(&index).is_ok());
            // Do not make a new physical connection even between free copper or addressed nets
            // of the same name. Existing, lawful contacts are not spacing violations.
            if check.conflicting_nets || (!attached && check.touches) || (check.clearance_violation && !attached) {
                return Ok(Some(Stop::new("clearance", Some(&other.name))));
            }
        }
        let hole = self.around.drills.as_ref().and_then(|drills| drills.blocking_hole(self.around.query, self.source, &contour, &[self.track.layer]));
        Ok(hole.map(|hole| Stop::new("hole_to_copper", Some(&hole))))
    }

    /// An `attachment` stop naming the first original contact that `width_nm` would no longer touch.
    fn retain_contacts(&self, width_nm: i64, contacts: &Contacts) -> Option<Stop> {
        let contour = self.contour(width_nm);
        contacts.sources.iter().find_map(|index| {
            self.overlay
                .object(ObstacleId::Source(*index))
                .and_then(|part| (!contour.touches(&part.contour)).then(|| Stop::new("attachment", Some(&part.name))))
        })
    }

    /// A growing capsule still covers its original copper. If two selected tracks lose contact,
    /// reject only the shrinking side(s) and retry around the restored copper. Final review checks
    /// both sides of the actual selection regardless of which way the width changed.
    fn shrink_stop(&self, width_nm: i64, contacts: &Contacts) -> Option<Stop> {
        if width_nm < self.track.width_nm { self.retain_contacts(width_nm, contacts) } else { None }
    }

    /// Whether `stop` still explains why `width_nm` is blocked against the current overlay.
    fn stop_still_holds(&self, width_nm: i64, contacts: &Contacts, stop: &Stop) -> Result<bool, CommandError> {
        let contour = self.contour(width_nm);
        let layers = [self.track.layer];
        match stop.reason {
            "outline" => Ok(!self.around.outline.allows_copper(&contour, self.edge_nm)),
            "rule_area" => {
                let checks = self.overlay.probe(&contour, &layers, Some(ObstacleId::Source(self.source)))?;
                let source = self
                    .overlay
                    .object(ObstacleId::Source(self.source))
                    .ok_or_else(|| CommandError::Unavailable("Track contour unavailable.".into()))?;
                let area = checks.authority.restricted_area(&contour, &layers, Restriction::Tracks, &source.intended_nets)?;
                Ok(area.as_deref() == stop.blocker.as_deref())
            }
            "clearance" => {
                let Some(blocker) = stop.blocker.as_deref() else { return Ok(false) };
                let checks = self.overlay.probe(&contour, &layers, Some(ObstacleId::Source(self.source)))?;
                Ok(checks.decisions.into_iter().any(|check| {
                    let Some(other) = self.overlay.object(check.obstacle) else { return false };
                    if other.name != blocker {
                        return false;
                    }
                    let attached = matches!(check.obstacle, ObstacleId::Source(index) if contacts.sources.binary_search(&index).is_ok());
                    check.conflicting_nets || (!attached && check.touches) || (check.clearance_violation && !attached)
                }))
            }
            "hole_to_copper" => {
                let hole = self.around.drills.as_ref().and_then(|drills| drills.blocking_hole(self.around.query, self.source, &contour, &layers));
                Ok(hole.as_deref() == stop.blocker.as_deref())
            }
            "attachment" => {
                if width_nm >= self.track.width_nm {
                    return Ok(false);
                }
                let Some(blocker) = stop.blocker.as_deref() else { return Ok(false) };
                Ok(contacts.sources.iter().any(|index| {
                    self.overlay.object(ObstacleId::Source(*index)).is_some_and(|part| part.name == blocker && !contour.touches(&part.contour))
                }))
            }
            _ => Ok(false),
        }
    }

    /// Largest legal width in `minimum..=preferred` and the stop that capped it (`None` when
    /// `preferred` fits). The caller has found `minimum` itself legal.
    fn largest_clear(&self, minimum: i64, preferred: i64, contacts: &Contacts) -> Result<(i64, Option<Stop>), CommandError> {
        let Some(blocker) = self.clearance(preferred, contacts)? else { return Ok((preferred, None)) };
        let (mut fits, mut fails) = (minimum, preferred);
        while fails - fits > 1 {
            let width = fits + (fails - fits) / 2;
            if self.clearance(width, contacts)?.is_some() {
                fails = width;
            } else {
                fits = width;
            }
        }
        Ok((fits, Some(self.clearance(fits + 1, contacts)?.unwrap_or(blocker))))
    }
}

/// Apply accepts only exact entries from the current revision's proposal.
pub(crate) fn review_schema() -> Value {
    let width = json!({"type":"integer","minimum":MIN_WIDTH_NM,"maximum":MAX_WIDTH_NM});
    json!({"type":"object","maxProperties":MAX_SELECTION,"propertyNames":{"format":"uuid"},"additionalProperties":{
        "type":"object","additionalProperties":false,"required":["revision","old_width_nm","requested_width_nm","new_width_nm"],
        "properties":{"revision":{"type":"integer","minimum":0},"old_width_nm":width,"requested_width_nm":width,"new_width_nm":width}
    }})
}

/// Per-copper-layer widening steps, parsed only through [`parse_widen`].
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Widen {
    steps_nm: BTreeMap<Uuid, Vec<i64>>,
}

/// JSON Schema of the `widen` parameter, as published in the command contract.
pub(crate) fn widen_schema() -> Value {
    json!({"type":"object","required":["steps_nm"],"additionalProperties":false,"properties":{
        "steps_nm":{"type":"object","minProperties":1,"maxProperties":MAX_LAYERS,"propertyNames":{"format":"uuid"},"additionalProperties":{
            "type":"array","minItems":1,"maxItems":MAX_STEPS,"uniqueItems":true,"items":{"type":"integer","minimum":MIN_WIDTH_NM,"maximum":MAX_WIDTH_NM}}}
    }})
}

/// Schema-level check of `tracks`: 1 to [`MAX_SELECTION`] distinct non-nil UUIDs.
/// Case-variant spellings of one UUID are rejected here so schema validation matches execution.
pub(crate) fn valid_track_ids(value: &Value) -> bool {
    let Some(ids) = value.as_array() else { return false };
    if ids.is_empty() || ids.len() > MAX_SELECTION {
        return false;
    }
    let mut seen = BTreeSet::new();
    ids.iter().all(|id| id.as_str().and_then(|s| Uuid::parse_str(s).ok()).is_some_and(|u| !u.is_nil() && seen.insert(u)))
}

/// The one strict `widen` parser shared by schema validation and execution. Only the object
/// form is accepted (serde would also take a positional array), and each raw `steps_nm` key
/// must name a distinct layer, so spellings of one UUID that differ only in case are refused
/// instead of silently collapsing.
fn parse_widen(value: &Value) -> Result<Widen, String> {
    let raw = value
        .as_object()
        .and_then(|object| object.get("steps_nm"))
        .and_then(Value::as_object)
        .ok_or("widen must be an object with a steps_nm object")?;
    let spec: Widen = serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    if spec.steps_nm.len() != raw.len() {
        return Err("widen.steps_nm names the same layer more than once".into());
    }
    let valid = (1..=MAX_LAYERS).contains(&spec.steps_nm.len())
        && spec.steps_nm.iter().all(|(layer, steps)| {
            !layer.is_nil()
                && (1..=MAX_STEPS).contains(&steps.len())
                && steps.iter().all(|w| (MIN_WIDTH_NM..=MAX_WIDTH_NM).contains(w))
                && steps.iter().collect::<BTreeSet<_>>().len() == steps.len()
        });
    if !valid {
        return Err("widen.steps_nm must contain per-layer lists of unique supported widths".into());
    }
    Ok(spec)
}

/// Schema-level check of `widen` through the shared strict parser.
pub(crate) fn valid_widen(value: &Value) -> bool {
    parse_widen(value).is_ok()
}

/// One selected segment's accepted width, rule targets, contacts and report state.
struct Row {
    track: Track,
    source: usize,
    width_nm: i64,
    preferred: i64,
    edge_nm: i64,
    contacts: Contacts,
    narrowed: Option<(i64, Stop)>,
    steps_taken_nm: Vec<i64>,
    /// The width before any explicit widening step.
    retraced_nm: i64,
    stop: Option<Stop>,
    /// Locked, or reserved by a pair or a matched length.
    protected: bool,
    /// Why the original width stays: protected routing, or no legal width was found.
    fixed: Option<Stop>,
    /// Provisional whole-board limit. Other widths may still change before the final fit.
    cap: Option<(i64, Stop)>,
    /// Row widths when `cap` came from a whole-board parallel/design stop.
    cap_widths: Option<Vec<i64>>,
}

impl Row {
    /// A probe of this row's centerline against `overlay`, excluding the row itself.
    fn probe<'a, 'q>(&'a self, overlay: &'a Overlay<'q>, around: &'a Surroundings<'q>) -> Probe<'a, 'q> {
        Probe { overlay, around, source: self.source, track: &self.track, edge_nm: self.edge_nm }
    }

    /// Accept `width_nm` for this row and mirror it into the shared overlay.
    fn install(&mut self, overlay: &mut Overlay<'_>, width_nm: i64) -> Result<(), CommandError> {
        if width_nm != self.width_nm {
            let contour = Contour::capsule(self.track.start, self.track.end, width_nm as f64 / 2.);
            overlay.replace(self.source, contour, vec![self.track.layer])?;
            self.width_nm = width_nm;
        }
        Ok(())
    }

    /// Return to the original width before another planning pass.
    fn reset(&mut self, overlay: &mut Overlay<'_>) -> Result<(), CommandError> {
        self.install(overlay, self.track.width_nm)?;
        self.narrowed = None;
        self.steps_taken_nm.clear();
        self.stop = self.fixed.clone();
        Ok(())
    }

    /// What this pass aims for: `target` within the row's cap, or `None` to keep the width.
    fn goal(&self, target: Option<&Target>) -> Option<Target> {
        let mut goal = target.filter(|_| self.fixed.is_none())?.clone();
        if let Some((cap, stop)) = &self.cap
            && *cap < goal.capped
        {
            goal.capped = *cap;
            goal.pad_stop = Some(stop.clone());
        }
        Some(goal)
    }

    /// Allow at most `width_nm` from now on, or keep the original width when that is below the
    /// smallest width `target` accepts or when `last` says that no more passes may lower it.
    fn limit(&mut self, width_nm: i64, stop: Stop, target: Option<&Target>, last: bool, widths: Vec<i64>) {
        if last || target.is_some_and(|target| width_nm < target.minimum) {
            self.fixed = Some(stop.clone());
        }
        self.cap = Some((width_nm, stop));
        self.cap_widths = Some(widths);
    }
}

/// Whole-track mode groups selected endpoint-connected runs on a layer. A branched run
/// has no single unambiguous track; refuse rather than widening some arms accidentally.
/// Locked segments never widen, so each is its own group and does not join its unlocked
/// neighbours: the unlocked parts of a run on either side widen as separate runs.
fn groups(rows: &[Row], whole: bool) -> Result<Vec<Vec<usize>>, CommandError> {
    if !whole {
        return Ok((0..rows.len()).map(|i| vec![i]).collect());
    }
    let mut by_end = BTreeMap::<_, Vec<usize>>::new();
    for (i, row) in rows.iter().enumerate() {
        for p in [row.track.start, row.track.end] {
            by_end.entry((row.track.layer, p.x_nm, p.y_nm)).or_default().push(i);
        }
    }
    if by_end.values().any(|ids| ids.len() > 2) {
        return Err(CommandError::InvalidParams("whole_track requires unbranched selected runs".into()));
    }
    let mut remaining: BTreeSet<_> = (0..rows.len()).collect();
    let mut result = Vec::new();
    while let Some(i) = remaining.pop_first() {
        let mut group = Vec::new();
        let mut todo = vec![i];
        while let Some(j) = todo.pop() {
            group.push(j);
            let track = &rows[j].track;
            if track.locked {
                continue;
            }
            for p in [track.start, track.end] {
                for &k in &by_end[&(track.layer, p.x_nm, p.y_nm)] {
                    if !rows[k].track.locked && remaining.remove(&k) {
                        todo.push(k);
                    }
                }
            }
        }
        group.sort_unstable();
        result.push(group);
    }
    Ok(result)
}

/// The first pad-limit, whole-board rule or clearance stop for widening every member of `group` to `width`
/// against the current overlay, or `None` when the whole group fits.
fn group_stop(overlay: &Overlay<'_>, around: &Surroundings<'_>, rows: &[Row], group: &[usize], width: i64) -> Result<Option<Stop>, CommandError> {
    for &i in group {
        let row = &rows[i];
        if let Some((cap, land)) = &row.contacts.land_cap
            && width > *cap
        {
            return Ok(Some(Stop::new("pad_limit", Some(land))));
        }
        if let Some((cap, stop)) = &row.cap
            && width > *cap
        {
            return Ok(Some(stop.clone()));
        }
        if let Some(stop) = row.probe(overlay, around).clearance(width, &row.contacts)? {
            return Ok(Some(stop));
        }
    }
    Ok(None)
}

/// Widen all eligible groups one width round at a time. Every group in a round is tried
/// against the same round-start widths, so the result does not depend on UUID order. Groups
/// that fit are installed together; any group that then clashes with another group grown in
/// the same round is rolled back to its round-start width and stopped. A whole run is
/// therefore kept or rolled back as one unit. A run already stopped by a member (for
/// example a narrowing) reports that member's stop on every member.
async fn widen(overlay: &mut Overlay<'_>, around: &Surroundings<'_>, rows: &mut [Row], spec: &Widen, whole: bool) -> Result<(), CommandError> {
    let groups = groups(rows, whole)?;
    for group in &groups {
        if let Some(stop) = group.iter().find_map(|&i| rows[i].stop.clone()) {
            for &i in group {
                if rows[i].stop.is_none() {
                    rows[i].stop = Some(stop.clone());
                }
            }
        }
    }
    let rounds: BTreeSet<_> = spec.steps_nm.values().flatten().copied().collect();
    for width in rounds {
        let start: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
        let mut grown = Vec::new();
        for (group_index, group) in groups.iter().enumerate() {
            yield_unit().await;
            let layer = rows[group[0]].track.layer;
            if !spec.steps_nm.get(&layer).is_some_and(|steps| steps.contains(&width))
                || group.iter().any(|&i| rows[i].stop.is_some() || width <= rows[i].preferred || width <= rows[i].width_nm)
            {
                continue;
            }
            match group_stop(overlay, around, rows, group, width)? {
                Some(stop) => group.iter().for_each(|&i| rows[i].stop = Some(stop.clone())),
                None => grown.push(group_index),
            }
        }
        for &group_index in &grown {
            for &i in &groups[group_index] {
                rows[i].install(overlay, width)?;
            }
        }
        let mut clashed = vec![false; grown.len()];
        let mut clashes = Vec::new();
        for (pos, &group_index) in grown.iter().enumerate() {
            yield_unit().await;
            if let Some(stop) = group_stop(overlay, around, rows, &groups[group_index], width)? {
                clashed[pos] = true;
                clashes.push((group_index, stop));
            }
        }
        for (group_index, stop) in &clashes {
            for &i in &groups[*group_index] {
                rows[i].install(overlay, start[i])?;
                rows[i].stop = Some(stop.clone());
            }
        }
        for (pos, group_index) in grown.into_iter().enumerate() {
            if !clashed[pos] {
                groups[group_index].iter().for_each(|&i| rows[i].steps_taken_nm.push(width));
            }
        }
    }
    Ok(())
}

/// Rule targets for one unlocked selected segment.
#[derive(Clone)]
struct Target {
    minimum: i64,
    capped: i64,
    /// What keeps `capped` below the preferred width: a joined land or a whole-board rule.
    pad_stop: Option<Stop>,
}

/// Try the ceilings together first. On conflict, share space by trying equal increments
/// from the most significant bit down. Only clashing increments are undone; reducing a
/// capsule cannot invalidate a successful clearance probe. Unlike discrete widening,
/// retrace can keep a partial gain. The last pass consumes any residual space in physical
/// order (including an indivisible nanometre), never selection or UUID order.
async fn grow_together(overlay: &mut Overlay<'_>, around: &Surroundings<'_>, rows: &mut [Row], ceilings: &[i64]) -> Result<(), CommandError> {
    let mut active: Vec<_> = (0..rows.len()).filter(|&i| rows[i].width_nm < ceilings[i]).collect();
    let mut step = 1_i64 << MAX_WIDTH_NM.ilog2().saturating_add(1);
    while !active.is_empty() && step > 0 {
        let mut trials = Vec::new();
        for &i in &active {
            yield_unit().await;
            let old = rows[i].width_nm;
            rows[i].install(overlay, ceilings[i].min(old + step))?;
            trials.push((i, old));
        }
        let mut rejected = Vec::new();
        for (i, old) in trials {
            yield_unit().await;
            let row = &rows[i];
            if row.probe(overlay, around).clearance(row.width_nm, &row.contacts)?.is_some() {
                rejected.push((i, old));
            }
        }
        for (i, old) in rejected {
            yield_unit().await;
            rows[i].install(overlay, old)?;
        }
        active.retain(|&i| rows[i].width_nm < ceilings[i]);
        step /= 2;
    }
    active.sort_by_key(|&i| {
        let track = &rows[i].track;
        let a = (track.start.x_nm, track.start.y_nm);
        let b = (track.end.x_nm, track.end.y_nm);
        (a.min(b), a.max(b))
    });
    for i in active {
        yield_unit().await;
        let row = &mut rows[i];
        let (width, _) = row.probe(overlay, around).largest_clear(row.width_nm, ceilings[i], &row.contacts)?;
        row.install(overlay, width)?;
    }
    Ok(())
}

/// Plan again from the prospective result, not just one rejected row at a time: a shrink can
/// need a growing contact that itself needs another shrink for clearance, even in a cycle.
/// Pin accepted widths in the overlay and retry all remaining targets together. Each retry
/// removes at least one eligible row, so there are at most MAX_SELECTION rounds.
async fn exact(overlay: &mut Overlay<'_>, around: &Surroundings<'_>, rows: &mut [Row], targets: &[Option<Target>]) -> Result<(), CommandError> {
    let mut eligible = vec![false; rows.len()];
    for (i, (row, target)) in rows.iter_mut().zip(targets).enumerate() {
        let Some(target) = target else { continue };
        if let Some(stop) = &target.pad_stop {
            row.stop = Some(stop.clone());
        } else {
            eligible[i] = row.preferred != row.track.width_nm;
        }
    }
    while eligible.contains(&true) {
        let previous: Vec<_> = rows.iter_mut().zip(&eligible).map(|(row, &pending)| if pending { row.stop.take() } else { None }).collect();
        exact_round(overlay, around, rows, &eligible).await?;
        let mut progressed = false;
        for (i, (row, prior)) in rows.iter_mut().zip(previous).enumerate() {
            yield_unit().await;
            if !eligible[i] {
                continue;
            }
            if row.width_nm == row.preferred {
                eligible[i] = false;
                progressed = true;
                row.stop = None;
            } else if let Some(stop) = prior
                && row.probe(overlay, around).stop_still_holds(row.preferred, &row.contacts, &stop)?
            {
                // Keep a mandatory blocker in preference to a second, incidental one.
                row.stop = Some(stop);
            }
        }
        if !progressed {
            break;
        }
    }
    Ok(())
}

/// Try the exact targets together. Unavoidable contact losses, intrinsic shrink clearance
/// failures and independently impossible solo growths are settled to a fixed point before
/// judging mutual shrink-vs-shrink losses or joint growth conflicts, so restoring a held
/// shrink or impossible growth immediately updates dependent attachment and clearance
/// decisions. Solo clearance failures that pass when `MutualHeld` shrinks are at preferred
/// stay `ProvisionalHold`, and joint growth conflicts seen while `MutualHeld` or
/// `ProvisionalHold` rows remain unsettled stay `JointDeferred`, until those holds settle:
/// truly blocked `MutualHeld` shrinks become `Permanent` (preferring blockers independent of
/// deferred growths), conflict-free `MutualHeld` shrinks reopen (`Reopened`), and any
/// `ProvisionalHold` or `JointDeferred` rows reopen (`Reopened`) together so the affected
/// conflict component is re-evaluated symmetrically. Before returning, a final viability pass
/// accepts any remaining unapplied row that has neither a final solo blocker nor a still-viable
/// competing proposal, and refreshes every remaining stop so no blocker refers to a discarded
/// intermediate width. Every non-returning main pass strictly increases at least one row's
/// monotone depth (`Active` -> `MutualHeld`/`ProvisionalHold`/`JointDeferred` -> `Reopened` ->
/// `Permanent`, at most 3 steps per row, so at most `3 * MAX_SELECTION + 1` passes), and each
/// non-returning final viability pass permanently applies at least one remaining eligible row
/// (at most `MAX_SELECTION + 1` passes).
async fn exact_round(overlay: &mut Overlay<'_>, around: &Surroundings<'_>, rows: &mut [Row], eligible: &[bool]) -> Result<(), CommandError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Active,
        MutualHeld,
        ProvisionalHold,
        JointDeferred,
        Reopened,
        Permanent,
    }
    let is_active = |state: State| matches!(state, State::Active | State::Reopened);
    let is_deferred_growth =
        |state: State, row: &Row| matches!(state, State::ProvisionalHold | State::JointDeferred) && row.preferred > row.track.width_nm;
    let mut states: Vec<_> = eligible.iter().map(|&pending| if pending { State::Active } else { State::Permanent }).collect();
    loop {
        let has_shrink = rows.iter().enumerate().any(|(i, row)| is_active(states[i]) && row.preferred < row.track.width_nm);
        let has_mutual = states.contains(&State::MutualHeld);
        if has_shrink {
            // Settle shrinking rows that lose a contact even at every neighbour's largest possible
            // width (including provisionally held or joint-deferred growths) before committing
            // dependent rejections.
            for (i, row) in rows.iter_mut().enumerate() {
                yield_unit().await;
                if !eligible[i] {
                    continue;
                }
                let can_grow = is_active(states[i]) || matches!(states[i], State::ProvisionalHold | State::JointDeferred);
                let width = if can_grow && row.preferred > row.track.width_nm { row.preferred } else { row.track.width_nm };
                row.install(overlay, width)?;
            }
            let mut blocked = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                yield_unit().await;
                if is_active(states[i])
                    && row.preferred < row.track.width_nm
                    && let Some(stop) = row.probe(overlay, around).retain_contacts(row.preferred, &row.contacts)
                {
                    blocked.push((i, stop));
                }
            }
            if !blocked.is_empty() {
                for (i, stop) in blocked {
                    states[i] = State::Permanent;
                    rows[i].stop = Some(stop);
                }
                continue;
            }
        }
        // Install the smallest width every active row can occupy in any valid exact solution:
        // active shrinks at preferred, active growths and held/permanent rows at original width.
        for (i, row) in rows.iter_mut().enumerate() {
            yield_unit().await;
            if !eligible[i] {
                continue;
            }
            let width = if is_active(states[i]) && row.preferred < row.track.width_nm { row.preferred } else { row.track.width_nm };
            row.install(overlay, width)?;
        }
        // Rule out any active shrink or growth that fails clearance even in this state. When
        // `MutualHeld` shrinks are present, recheck with them at preferred so only failures that
        // depend on those tentative holds stay `ProvisionalHold` while intrinsic failures settle
        // to `Permanent` immediately.
        let mut impossible = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            yield_unit().await;
            if is_active(states[i])
                && let Some(stop) = row.probe(overlay, around).clearance(row.preferred, &row.contacts)?
            {
                impossible.push((i, stop));
            }
        }
        if !impossible.is_empty() {
            if has_mutual {
                for (i, row) in rows.iter_mut().enumerate() {
                    yield_unit().await;
                    if states[i] == State::MutualHeld {
                        row.install(overlay, row.preferred)?;
                    }
                }
                for (i, stop) in impossible {
                    yield_unit().await;
                    if let Some(real_stop) = rows[i].probe(overlay, around).clearance(rows[i].preferred, &rows[i].contacts)? {
                        states[i] = State::Permanent;
                        rows[i].stop = Some(real_stop);
                    } else {
                        states[i] = if states[i] == State::Active { State::ProvisionalHold } else { State::Permanent };
                        rows[i].stop = Some(stop);
                    }
                }
            } else {
                for (i, stop) in impossible {
                    states[i] = State::Permanent;
                    rows[i].stop = Some(stop);
                }
            }
            continue;
        }
        // Install active growths at preferred alongside active shrinks.
        for (i, row) in rows.iter_mut().enumerate() {
            yield_unit().await;
            if is_active(states[i]) && row.preferred > row.track.width_nm {
                row.install(overlay, row.preferred)?;
            }
        }
        if has_shrink {
            // Settle mutual shrink-vs-shrink contact losses before judging joint growth conflicts.
            let mut lost = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                yield_unit().await;
                if is_active(states[i])
                    && row.preferred < row.track.width_nm
                    && let Some(stop) = row.probe(overlay, around).retain_contacts(row.preferred, &row.contacts)
                {
                    lost.push((i, stop));
                }
            }
            if !lost.is_empty() {
                for (i, stop) in lost {
                    states[i] = if states[i] == State::Active { State::MutualHeld } else { State::Permanent };
                    rows[i].stop = Some(stop);
                }
                continue;
            }
        }
        let mut rejected = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            yield_unit().await;
            if !is_active(states[i]) {
                continue;
            }
            let probe = row.probe(overlay, around);
            if let Some(stop) = probe.clearance(row.width_nm, &row.contacts)?.or_else(|| probe.shrink_stop(row.width_nm, &row.contacts)) {
                rejected.push((i, stop));
            }
        }
        if rejected.is_empty() {
            if has_mutual {
                let has_deferred = rows.iter().enumerate().any(|(i, row)| is_deferred_growth(states[i], row));
                // Tier 1: settle `MutualHeld` shrinks that fail even if provisionally held or
                // joint-deferred growths eventually reach preferred.
                if has_deferred {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if is_deferred_growth(states[i], row) {
                            row.install(overlay, row.preferred)?;
                        }
                    }
                }
                let mut settled_permanent = false;
                for (i, row) in rows.iter_mut().enumerate() {
                    yield_unit().await;
                    if states[i] != State::MutualHeld {
                        continue;
                    }
                    let (width, contacts) = (row.preferred, &row.contacts);
                    let probe = row.probe(overlay, around);
                    let stop = probe.clearance(width, contacts)?.or_else(|| probe.retain_contacts(width, contacts));
                    if let Some(stop) = stop {
                        states[i] = State::Permanent;
                        row.stop = Some(stop);
                        settled_permanent = true;
                    }
                }
                // Tier 2: if Tier 1 settled nothing and deferred growths exist, settle any
                // still-mutually-conflicting shrink that fails against the actual settled copper.
                if !settled_permanent && has_deferred {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] == State::MutualHeld {
                            row.install(overlay, row.preferred)?;
                        }
                    }
                    let mut still_mutual = vec![false; rows.len()];
                    for (i, row) in rows.iter().enumerate() {
                        yield_unit().await;
                        if states[i] != State::MutualHeld {
                            continue;
                        }
                        let (width, contacts) = (row.preferred, &row.contacts);
                        let probe = row.probe(overlay, around);
                        still_mutual[i] = probe.clearance(width, contacts)?.is_some() || probe.retain_contacts(width, contacts).is_some();
                    }
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] == State::MutualHeld || is_deferred_growth(states[i], row) {
                            row.install(overlay, row.track.width_nm)?;
                        }
                    }
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if !still_mutual[i] {
                            continue;
                        }
                        let (width, contacts) = (row.preferred, &row.contacts);
                        let probe = row.probe(overlay, around);
                        let stop = probe.clearance(width, contacts)?.or_else(|| probe.retain_contacts(width, contacts));
                        if let Some(stop) = stop {
                            states[i] = State::Permanent;
                            row.stop = Some(stop);
                            settled_permanent = true;
                        }
                    }
                } else if has_deferred {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if is_deferred_growth(states[i], row) {
                            row.install(overlay, row.track.width_nm)?;
                        }
                    }
                }
                // Reopen any remaining `MutualHeld` shrink that is now conflict-free against the
                // settled overlay and every other remaining `MutualHeld` shrink.
                let mut freed_mutual = Vec::new();
                if states.contains(&State::MutualHeld) {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] == State::MutualHeld {
                            row.install(overlay, row.preferred)?;
                        }
                    }
                    for (i, row) in rows.iter().enumerate() {
                        yield_unit().await;
                        if states[i] != State::MutualHeld {
                            continue;
                        }
                        let (width, contacts) = (row.preferred, &row.contacts);
                        let probe = row.probe(overlay, around);
                        if probe.clearance(width, contacts)?.is_none() && probe.retain_contacts(width, contacts).is_none() {
                            freed_mutual.push(i);
                        }
                    }
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] == State::MutualHeld {
                            row.install(overlay, row.track.width_nm)?;
                        }
                    }
                    for &i in &freed_mutual {
                        states[i] = State::Reopened;
                        rows[i].stop = None;
                    }
                }
                if settled_permanent || !freed_mutual.is_empty() {
                    continue;
                }
                // Remaining `MutualHeld` rows are symmetric mutual pairs; settle them permanently
                // so provisional and joint-deferred rows re-evaluate against the settled shrinks.
                for state in &mut states {
                    if *state == State::MutualHeld {
                        *state = State::Permanent;
                    }
                }
            }
            // Retry provisionally held and joint-deferred rows together against the settled
            // shrinks (lowering active growths to original width so the entire affected conflict
            // component competes symmetrically in the next pass).
            let has_provisional = states.contains(&State::ProvisionalHold);
            let has_joint_deferred = states.contains(&State::JointDeferred);
            if has_provisional || has_joint_deferred {
                for (i, row) in rows.iter_mut().enumerate() {
                    yield_unit().await;
                    if is_active(states[i]) && row.preferred > row.track.width_nm {
                        row.install(overlay, row.track.width_nm)?;
                    }
                }
                let mut reopened = false;
                if has_provisional {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] != State::ProvisionalHold {
                            continue;
                        }
                        if let Some(stop) = row.probe(overlay, around).clearance(row.preferred, &row.contacts)? {
                            states[i] = State::Permanent;
                            row.stop = Some(stop);
                        } else {
                            states[i] = State::Reopened;
                            row.stop = None;
                            reopened = true;
                        }
                    }
                }
                if has_joint_deferred {
                    for (i, row) in rows.iter_mut().enumerate() {
                        yield_unit().await;
                        if states[i] == State::JointDeferred {
                            states[i] = State::Reopened;
                            row.stop = None;
                            reopened = true;
                        }
                    }
                }
                if reopened {
                    continue;
                }
                for (i, row) in rows.iter_mut().enumerate() {
                    yield_unit().await;
                    if is_active(states[i]) && row.preferred > row.track.width_nm {
                        row.install(overlay, row.preferred)?;
                    }
                }
            }
            // Re-evaluate unapplied eligible rows against the final settled overlay so no row
            // without a final solo blocker or a still-viable competing proposal stays discarded,
            // and every remaining stop holds in the final plan.
            loop {
                let mut viable_growths = Vec::new();
                let mut viable_shrinks = Vec::new();
                for (i, row) in rows.iter_mut().enumerate() {
                    yield_unit().await;
                    if !eligible[i] || row.width_nm == row.preferred {
                        continue;
                    }
                    let (width, contacts) = (row.preferred, &row.contacts);
                    let probe = row.probe(overlay, around);
                    let solo = probe.clearance(width, contacts)?.or_else(|| probe.shrink_stop(width, contacts));
                    if let Some(stop) = solo {
                        let keep = match &row.stop {
                            Some(existing) => probe.stop_still_holds(width, contacts, existing)?,
                            None => false,
                        };
                        if !keep {
                            row.stop = Some(stop);
                        }
                    } else if width > row.track.width_nm {
                        viable_growths.push(i);
                    } else {
                        viable_shrinks.push(i);
                    }
                }
                let mut unblocked_shrinks = Vec::new();
                if !viable_shrinks.is_empty() {
                    for &i in &viable_shrinks {
                        yield_unit().await;
                        rows[i].install(overlay, rows[i].preferred)?;
                    }
                    for &i in &viable_shrinks {
                        yield_unit().await;
                        let row = &mut rows[i];
                        let (width, contacts) = (row.preferred, &row.contacts);
                        let probe = row.probe(overlay, around);
                        if let Some(stop) = probe.clearance(width, contacts)?.or_else(|| probe.retain_contacts(width, contacts)) {
                            let keep = match &row.stop {
                                Some(existing) => probe.stop_still_holds(width, contacts, existing)?,
                                None => false,
                            };
                            if !keep {
                                row.stop = Some(stop);
                            }
                        } else {
                            unblocked_shrinks.push(i);
                        }
                    }
                    for &i in &viable_shrinks {
                        yield_unit().await;
                        rows[i].install(overlay, rows[i].track.width_nm)?;
                    }
                }
                if !unblocked_shrinks.is_empty() {
                    for i in unblocked_shrinks {
                        yield_unit().await;
                        rows[i].install(overlay, rows[i].preferred)?;
                        rows[i].stop = None;
                    }
                    continue;
                }
                let mut unblocked_growths = Vec::new();
                if !viable_growths.is_empty() {
                    for &i in &viable_growths {
                        yield_unit().await;
                        rows[i].install(overlay, rows[i].preferred)?;
                    }
                    for &i in &viable_growths {
                        yield_unit().await;
                        let row = &mut rows[i];
                        let (width, contacts) = (row.preferred, &row.contacts);
                        let probe = row.probe(overlay, around);
                        if let Some(stop) = probe.clearance(width, contacts)? {
                            let keep = match &row.stop {
                                Some(existing) => probe.stop_still_holds(width, contacts, existing)?,
                                None => false,
                            };
                            if !keep {
                                row.stop = Some(stop);
                            }
                        } else {
                            unblocked_growths.push(i);
                        }
                    }
                    for &i in &viable_growths {
                        yield_unit().await;
                        rows[i].install(overlay, rows[i].track.width_nm)?;
                    }
                }
                if unblocked_growths.is_empty() {
                    return Ok(());
                }
                for i in unblocked_growths {
                    yield_unit().await;
                    rows[i].install(overlay, rows[i].preferred)?;
                    rows[i].stop = None;
                }
            }
        }
        // Both sides can report the same collision. Remove failed growth first and
        // recheck the narrower neighbour against the copper that will actually remain.
        // Defer joint-only rejections while mutual or provisional holds are still unsettled.
        let reject_growth = rejected.iter().any(|&(i, _)| rows[i].width_nm > rows[i].track.width_nm);
        let defer_joint = has_mutual || states.contains(&State::ProvisionalHold);
        for (i, stop) in rejected {
            if reject_growth && rows[i].width_nm < rows[i].track.width_nm {
                continue;
            }
            states[i] = if defer_joint && states[i] == State::Active { State::JointDeferred } else { State::Permanent };
            rows[i].install(overlay, rows[i].track.width_nm)?;
            rows[i].stop = Some(stop);
        }
    }
}

/// Rows that had no legal width during `retrace`, distinguishing unavoidable failures from
/// contact losses caused only by provisional shared-growth allocation.
enum Unfit {
    None,
    Mandatory(Vec<(usize, Stop)>),
    /// Minimum widths that passed separately but failed when installed together.
    JointMinimum(Vec<(usize, Stop)>),
    Provisional(Vec<(usize, Stop)>),
}

/// Lifecycle of a row's hold across planning passes. Each transition strictly advances the
/// variant order, bounding retries without preventing conditional release or one growth recovery.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    Initial,
    Conditional,
    Released,
    Fixed,
    /// Same depth as Fixed, but still competing with other raised minimum widths.
    Rival,
    Recovered,
    Permanent,
}

/// Reserve minimum widths, then restore supporting contact floors and existing legal copper
/// before sharing remaining clearance. This settles forced shrinkage (including rule areas)
/// and mandatory attachment holds before any joint minimum collision or growth. Derive stops
/// from the final overlay, not from a transient collision during planning.
///
/// Returns rows with no legal width, distinguishing unavoidable holds from provisional
/// shared-growth attachment losses that `plan` rechecks once neighbours settle.
async fn retrace(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    targets: &[Option<Target>],
    floors: &[i64],
) -> Result<Unfit, CommandError> {
    let mut unfit = Vec::new();
    let raised_min = rows.iter().zip(targets).any(|(row, target)| target.as_ref().is_some_and(|target| target.minimum > row.track.width_nm));
    let can_shrink = rows.iter().zip(targets).any(|(row, target)| target.as_ref().is_some_and(|target| target.minimum < row.track.width_nm));
    // Install each row's smallest possible width first to distinguish intrinsic minimum failures
    // and mandatory shrink attachment holds from collisions with provisional minimum growth.
    if raised_min || can_shrink {
        for (row, target) in rows.iter_mut().zip(targets) {
            yield_unit().await;
            if let Some(target) = target {
                row.install(overlay, target.minimum.min(row.track.width_nm))?;
            }
        }
        for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
            yield_unit().await;
            if let Some(target) = target
                && let Some(stop) = row.probe(overlay, around).clearance(target.minimum, &row.contacts)?
            {
                unfit.push((i, stop));
            }
        }
        if !unfit.is_empty() {
            return Ok(Unfit::Mandatory(unfit));
        }
    }
    let mut solo_caps = None;
    if can_shrink {
        let mut caps = Vec::with_capacity(rows.len());
        for (row, target) in rows.iter().zip(targets) {
            yield_unit().await;
            let cap = match target {
                Some(target) => row.probe(overlay, around).largest_clear(target.minimum, target.capped, &row.contacts)?.0,
                None => row.width_nm,
            };
            caps.push(cap);
        }
        // First catch shrinking rows that lose a contact even at every neighbour's largest
        // achievable width, before committing dependent shrink or growth rejections.
        for (i, row) in rows.iter_mut().enumerate() {
            yield_unit().await;
            row.install(overlay, caps[i].max(row.track.width_nm))?;
        }
        for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
            yield_unit().await;
            if target.is_some()
                && caps[i] < row.track.width_nm
                && let Some(stop) = row.probe(overlay, around).retain_contacts(caps[i], &row.contacts)
            {
                unfit.push((i, stop));
            }
        }
        if !unfit.is_empty() {
            return Ok(Unfit::Mandatory(unfit));
        }
        // Next settle mutual shrink-vs-shrink contact losses at solo ceilings before checking
        // joint raised minima or growth conflicts.
        for (i, row) in rows.iter_mut().enumerate() {
            yield_unit().await;
            row.install(overlay, caps[i])?;
        }
        for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
            yield_unit().await;
            if target.is_some()
                && caps[i] < row.track.width_nm
                && let Some(stop) = row.probe(overlay, around).retain_contacts(caps[i], &row.contacts)
            {
                unfit.push((i, stop));
            }
        }
        if !unfit.is_empty() {
            return Ok(Unfit::Mandatory(unfit));
        }
        if !raised_min {
            solo_caps = Some(caps);
        }
    }
    for (row, target) in rows.iter_mut().zip(targets) {
        yield_unit().await;
        if let Some(target) = target {
            row.install(overlay, target.minimum)?;
        }
    }
    let caps = match solo_caps {
        Some(caps) => caps,
        None => {
            let mut caps = Vec::with_capacity(rows.len());
            for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
                yield_unit().await;
                let probe = row.probe(overlay, around);
                let cap = match target {
                    Some(target) => match probe.clearance(target.minimum, &row.contacts)? {
                        Some(stop) => {
                            unfit.push((i, stop));
                            continue;
                        }
                        None => probe.largest_clear(target.minimum, target.capped, &row.contacts)?.0,
                    },
                    None => row.width_nm,
                };
                caps.push(cap);
            }
            if !unfit.is_empty() {
                return Ok(Unfit::JointMinimum(unfit));
            }
            caps
        }
    };
    let existing: Vec<i64> = rows.iter().zip(&caps).map(|(row, &cap)| row.track.width_nm.min(cap)).collect();
    grow_together(overlay, around, rows, &existing).await?;
    if floors.iter().any(|&floor| floor > 0) {
        let supported: Vec<i64> = rows.iter().zip(&caps).zip(floors).map(|((row, &cap), &floor)| row.width_nm.max(floor).min(cap)).collect();
        grow_together(overlay, around, rows, &supported).await?;
    }
    grow_together(overlay, around, rows, &caps).await?;
    for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
        yield_unit().await;
        if target.is_some()
            && let Some(stop) = row.probe(overlay, around).shrink_stop(row.width_nm, &row.contacts)
        {
            unfit.push((i, stop));
        }
    }
    if !unfit.is_empty() {
        // Prefer independent contact losses against non-shrinking or restored neighbours before
        // returning mutual shrink-vs-shrink losses.
        let achieved: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
        for row in rows.iter_mut() {
            yield_unit().await;
            row.install(overlay, row.width_nm.max(row.track.width_nm))?;
        }
        let mut independent = Vec::new();
        for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
            yield_unit().await;
            if target.is_some()
                && let Some(stop) = row.probe(overlay, around).shrink_stop(achieved[i], &row.contacts)
            {
                independent.push((i, stop));
            }
        }
        return Ok(Unfit::Provisional(if independent.is_empty() { unfit } else { independent }));
    }
    for (row, target) in rows.iter_mut().zip(targets) {
        yield_unit().await;
        let Some(target) = target else { continue };
        let width = row.width_nm;
        let stop = if width < target.capped { row.probe(overlay, around).clearance(width + 1, &row.contacts)? } else { None };
        if let Some(reason) = stop.or_else(|| target.pad_stop.clone()) {
            row.narrowed = Some((width, reason.clone()));
            row.stop = Some(reason);
        }
    }
    Ok(Unfit::None)
}

/// Exact retrace and explicit steps are discrete decisions, not shared growth allowances.
#[derive(Clone, Copy)]
enum ExactTrial<'a> {
    /// Rule out independently impossible growth before local clearance rivals compete.
    Optimistic(&'a [Option<Target>]),
    /// Re-evaluate solo parallel viability of all planned growths against the shrinks that
    /// survived local planning, including rows locally rejected as clearance rivals.
    Surviving(&'a [Option<Target>], &'a [bool]),
    /// Check preferred widths against the shrinks that actually survived planning.
    Preferred(&'a [bool]),
    /// Check additional steps against the already safe retraced widths.
    Steps,
}

/// Finds the widths at which widened tracks would run beside another net for longer than a
/// parallel run limit allows. The rule adds up lengths over the whole board, so a trial of one
/// contour cannot answer it.
struct ParallelGuard<'a> {
    query: &'a ClearanceQuery,
    target: BoardTarget,
    /// The board with the widths under test.
    trial: Project,
    /// Runs that are too long on the starting board.
    before: LongRuns,
}

impl<'a> ParallelGuard<'a> {
    /// Measure the starting board, or return `None` when it has no parallel run limit.
    async fn new(source: &Source, query: &'a ClearanceQuery) -> Result<Option<Self>, CommandError> {
        if query.authority().rules().parallel_runs.is_empty() {
            return Ok(None);
        }
        let mut guard = Self { query, target: source.target, trial: (*source.snapshot).clone(), before: LongRuns::new() };
        guard.before = guard.runs(&[]).await?;
        Ok(Some(guard))
    }

    /// The runs over their limit with these widths of tracks.
    async fn runs(&mut self, widths: &[(Uuid, i64)]) -> Result<LongRuns, CommandError> {
        let board = Arc::make_mut(&mut self.trial.board);
        for (id, width_nm) in widths {
            if let Ok(pos) = board.tracks.binary_search_by_key(id, |track| track.id) {
                board.tracks[pos].width_nm = *width_nm;
            }
        }
        let view = self.trial.board_view(self.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let authority = self.query.authority();
        Ok(long_runs(view, self.query.geometry(), authority.class_rules(), &authority.rules().parallel_runs).await)
    }

    /// What the first run says that the accepted widths make too long, or longer still.
    async fn violation(&mut self, rows: &[Row]) -> Result<Option<String>, CommandError> {
        let after = self.runs(&rows.iter().map(|row| (row.track.id, row.width_nm)).collect::<Vec<_>>()).await?;
        Ok(worse_runs(&self.before, &after).first().and_then(|run| after.get(run)).map(|finding| finding.message.clone()))
    }

    /// Parallel-run stop when `rows[index]` takes `width_nm` beside the other rows' accepted widths.
    async fn trial_stop(&mut self, rows: &[Row], index: usize, width_nm: i64) -> Result<Option<Stop>, CommandError> {
        let widths: Vec<_> = rows.iter().enumerate().map(|(j, row)| (row.track.id, if j == index { width_nm } else { row.width_nm })).collect();
        let after = self.runs(&widths).await?;
        let Some(finding) = worse_runs(&self.before, &after).first().and_then(|run| after.get(run)) else { return Ok(None) };
        Ok(Some(self.run_stop(&rows[index], &finding.items)))
    }

    /// Whether `recorded` still describes a parallel-run violation when `rows[index]` takes
    /// `width_nm` beside `other`.
    async fn has_trial_stop(&mut self, rows: &[Row], other: &[i64], index: usize, width_nm: i64, recorded: &Stop) -> Result<bool, CommandError> {
        let widths: Vec<_> =
            rows.iter().zip(other).enumerate().map(|(j, (row, &other))| (row.track.id, if j == index { width_nm } else { other })).collect();
        let after = self.runs(&widths).await?;
        Ok(worse_runs(&self.before, &after)
            .into_iter()
            .filter_map(|run| after.get(&run))
            .any(|finding| self.run_stop(&rows[index], &finding.items) == *recorded))
    }

    /// Name a track on the other net of this specific run.
    fn run_stop(&self, row: &Row, items: &[String]) -> Stop {
        let own = &self.query.objects()[row.source].intended_nets;
        let other = items
            .iter()
            .find(|item| self.query.objects().iter().any(|obj| obj.kind == ObjectKind::Track && obj.name == **item && &obj.intended_nets != own));
        Stop::new("parallel_run", other.map(String::as_str))
    }

    /// Keep shrinks in place and try each implicated growth with the others restored. If any
    /// fails alone, remove only those failures and let the planner retry the survivors together.
    /// Otherwise the conflict is joint: decline the competing proposals symmetrically. Never
    /// let an optional step veto a preferred width that was safe without it.
    async fn exact_limits(&mut self, rows: &[Row], phase: ExactTrial<'_>) -> Result<Vec<(usize, i64, Stop)>, CommandError> {
        let mut widths = Vec::with_capacity(rows.len());
        let mut baseline = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            let original = row.track.width_nm;
            let width = match phase {
                ExactTrial::Optimistic(goals) if goals[i].as_ref().is_some_and(|goal| goal.pad_stop.is_none()) => row.preferred,
                ExactTrial::Optimistic(_) => original,
                ExactTrial::Surviving(goals, _) if goals[i].as_ref().is_some_and(|goal| goal.pad_stop.is_none()) && row.preferred > original => {
                    row.preferred
                }
                ExactTrial::Surviving(_, _) => row.width_nm,
                ExactTrial::Preferred(_) => row.retraced_nm,
                ExactTrial::Steps => row.width_nm,
            };
            let base = match phase {
                ExactTrial::Steps => row.retraced_nm,
                ExactTrial::Surviving(_, pinned) if pinned[i] => row.width_nm,
                ExactTrial::Surviving(_, _) => original.min(row.width_nm),
                ExactTrial::Preferred(pinned) if pinned[i] => row.retraced_nm,
                ExactTrial::Optimistic(_) | ExactTrial::Preferred(_) => original.min(width),
            };
            widths.push((row.track.id, width));
            baseline.push((row.track.id, base));
        }
        let growths: BTreeMap<_, _> = (0..rows.len()).filter(|&i| widths[i] != baseline[i]).map(|i| (rows[i].track.id.to_string(), i)).collect();
        if growths.is_empty() {
            return Ok(Vec::new());
        }
        let after = self.runs(&widths).await?;
        let worse: BTreeSet<_> = worse_runs(&self.before, &after).into_iter().collect();
        let mut rivals = BTreeMap::new();
        for run in &worse {
            yield_unit().await;
            let finding = &after[run];
            for item in &finding.items {
                if let Some(&i) = growths.get(item) {
                    rivals.entry(i).or_insert(&finding.items);
                }
            }
        }
        let mut solo = Vec::new();
        let mut joint = Vec::new();
        for (i, items) in rivals {
            yield_unit().await;
            let row = &rows[i];
            let base = baseline[i];
            let rollback = match phase {
                ExactTrial::Steps => row.steps_taken_nm.iter().nth_back(1).copied().unwrap_or(row.retraced_nm),
                _ => base.1,
            };
            baseline[i] = widths[i];
            let trial = self.runs(&baseline).await?;
            baseline[i] = base;
            if let Some(run) = worse_runs(&self.before, &trial).first() {
                solo.push((i, rollback, self.run_stop(row, &trial[run].items)));
            } else if !matches!(phase, ExactTrial::Optimistic(_) | ExactTrial::Surviving(_, _)) {
                joint.push((i, rollback, self.run_stop(row, items)));
            }
        }
        if !solo.is_empty() {
            return Ok(solo);
        }
        if joint.len() <= 2 {
            return Ok(joint);
        }
        // A run aggregates stretches across a net pair. A third track already contributing its
        // full length need not give way merely because it appears in the same finding. Compare
        // with each width restored, keeping both sides of a genuine joint conflict symmetric.
        let mut causal = Vec::new();
        for &(i, rollback, _) in &joint {
            yield_unit().await;
            let proposed = widths[i];
            widths[i] = baseline[i];
            let without = self.runs(&widths).await?;
            widths[i] = proposed;
            if let Some(run) = worse_runs(&without, &after).into_iter().find(|run| worse.contains(run)) {
                causal.push((i, rollback, self.run_stop(&rows[i], &after[&run].items)));
            }
        }
        // Overlapping contributions can mask one another even when none can be singled out.
        Ok(if causal.is_empty() { joint } else { causal })
    }

    /// Largest retraced widths that keep every run within its limit, for the rows that must give
    /// way. Tracks that share an over-long run grow by the same amount, up to their retraced
    /// widths, before optional widening steps are considered.
    async fn partial_limits(&mut self, rows: &[Row]) -> Result<Vec<(usize, i64, Stop)>, CommandError> {
        let after = self.runs(&rows.iter().map(|row| (row.track.id, row.retraced_nm)).collect::<Vec<_>>()).await?;
        let mut sets = Vec::<GrowthSet>::new();
        for run in worse_runs(&self.before, &after) {
            let Some(finding) = after.get(&run) else { continue };
            let items: BTreeSet<_> = finding.items.iter().map(String::as_str).collect();
            let grown = |row: &Row| row.retraced_nm > row.track.width_nm && items.contains(row.track.id.to_string().as_str());
            let members: BTreeSet<_> = (0..rows.len()).filter(|&i| grown(&rows[i])).collect();
            if members.is_empty() {
                // The design check of the whole plan finds the track that causes it.
                continue;
            }
            // Even on a net pair already over its limit, another stretch can grow until it
            // starts contributing to that run. Only the retraced growth is known to fail.
            let mut set = GrowthSet { members, runs: BTreeSet::from([run]), fits: 0, fails: 0 };
            // Joining sets keeps each track in one of them.
            for other in std::mem::take(&mut sets) {
                if other.members.is_disjoint(&set.members) {
                    sets.push(other);
                } else {
                    set.members.extend(other.members);
                    set.runs.extend(other.runs);
                }
            }
            set.fails = set.members.iter().map(|&i| rows[i].retraced_nm - rows[i].track.width_nm).max().unwrap_or_default();
            sets.push(set);
        }
        while sets.iter().any(|set| set.fails - set.fits > 1) {
            let mut widths: BTreeMap<_, _> = rows.iter().map(|row| (row.track.id, row.retraced_nm)).collect();
            for set in &sets {
                widths.extend(set.members.iter().map(|&i| (rows[i].track.id, rows[i].retraced_nm.min(rows[i].track.width_nm + set.middle()))));
            }
            let trial = self.runs(&widths.into_iter().collect::<Vec<_>>()).await?;
            let worse: BTreeSet<_> = worse_runs(&self.before, &trial).into_iter().collect();
            for set in &mut sets {
                let middle = set.middle();
                if set.runs.is_disjoint(&worse) {
                    set.fits = middle;
                } else {
                    set.fails = middle;
                }
            }
        }
        let nets: BTreeMap<_, _> = self
            .query
            .objects()
            .iter()
            .filter(|item| item.kind == ObjectKind::Track && !sets.is_empty())
            .map(|item| (item.name.as_str(), &item.intended_nets))
            .collect();
        let mut limits = Vec::new();
        for set in &sets {
            let items: BTreeSet<_> = set.runs.iter().filter_map(|run| after.get(run)).flat_map(|finding| &finding.items).collect();
            for &i in &set.members {
                let row = &rows[i];
                let width_nm = row.track.width_nm + set.fits;
                if width_nm < row.retraced_nm {
                    let own = &self.query.objects()[row.source].intended_nets;
                    let other = items.iter().find(|item| nets.get(item.as_str()).is_some_and(|nets| *nets != own));
                    limits.push((i, width_nm, Stop::new("parallel_run", other.map(|item| item.as_str()))));
                }
            }
        }
        Ok(limits)
    }
}

/// Widened tracks tied together by over-long runs, and the bounds of their common growth.
struct GrowthSet {
    members: BTreeSet<usize>,
    runs: BTreeSet<RunId>,
    /// Growth in nanometres known to keep every run legal.
    fits: i64,
    /// Growth known to make one of them too long.
    fails: i64,
}

impl GrowthSet {
    /// The growth to try next.
    fn middle(&self) -> i64 {
        self.fits + (self.fails - self.fits) / 2
    }
}

/// The board with `width` for each row, or `None` when no width changed.
fn candidate(snapshot: &Project, rows: &[Row], width: impl Fn(usize) -> i64) -> Result<Option<Arc<Project>>, CommandError> {
    let changed: Vec<_> = rows.iter().enumerate().map(|(i, row)| (&row.track, width(i))).filter(|(track, width)| *width != track.width_nm).collect();
    if changed.is_empty() {
        return Ok(None);
    }
    let mut next = snapshot.clone();
    let board = Arc::make_mut(&mut next.board);
    for (track, width_nm) in changed {
        if let Ok(pos) = board.tracks.binary_search_by_key(&track.id, |track| track.id) {
            board.tracks[pos].width_nm = width_nm;
            board.tracks[pos].validate().map_err(CommandError::InvalidParams)?;
        }
    }
    protect_locked(snapshot, &next)?;
    Ok(Some(Arc::new(next)))
}

/// Finds which of the planned widths cause findings on the whole board, and what fits instead.
struct Culprits<'p, 'g> {
    gate: &'p mut DesignGate<'g>,
    snapshot: &'p Project,
    rows: &'p [Row],
    /// Changed rows by place, so the result does not depend on selection or UUID order.
    order: Vec<usize>,
    /// Safe baseline width for each row (original width during rule fitting, retraced width during steps).
    baseline: Vec<i64>,
    /// The width under test for each row.
    widths: Vec<i64>,
    /// The findings of the whole plan. Others only show while part of it is in place.
    keys: BTreeSet<String>,
}

impl Culprits<'_, '_> {
    /// The first of the plan's findings that remains with only the first `count` rows changed.
    async fn finding(&mut self, count: usize) -> Result<Option<NewFinding>, CommandError> {
        let changed: BTreeSet<_> = self.order[..count].iter().copied().collect();
        let width = |i: usize| if changed.contains(&i) { self.widths[i] } else { self.baseline[i] };
        let Some(next) = candidate(self.snapshot, self.rows, width)? else { return Ok(None) };
        Ok(self.gate.new_findings(&next).await?.into_iter().find(|finding| self.keys.contains(&finding.key)))
    }

    /// The width for the last of the first `count` rows, which causes `finding` at its planned
    /// width while the rows before it cause none. Explicit steps are undone one by one down to the
    /// safe retraced width; during rule fitting, a partial fit takes the largest width that causes
    /// no finding.
    async fn fit(&mut self, count: usize, mut finding: NewFinding, minimum: i64, partial: bool) -> Result<(i64, NewFinding), CommandError> {
        let i = self.order[count - 1];
        let row = &self.rows[i];
        let base = self.baseline[i];
        let mut fails = self.widths[i];
        let taken = &row.steps_taken_nm;
        let earlier = taken.iter().rev().skip(1).copied().chain((!taken.is_empty()).then_some(row.retraced_nm));
        for width in earlier.take_while(|&width| width != base) {
            self.widths[i] = width;
            match self.finding(count).await? {
                Some(found) => (fails, finding) = (width, found),
                None => return Ok((width, finding)),
            }
        }
        let mut fits = base;
        if partial && taken.is_empty() && fails == row.retraced_nm {
            while fails - fits > 1 {
                let middle = fits + (fails - fits) / 2;
                self.widths[i] = middle;
                match self.finding(count).await? {
                    Some(found) => (fails, finding) = (middle, found),
                    None => fits = middle,
                }
            }
            if fits < minimum {
                fits = base;
            }
        }
        self.widths[i] = fits;
        Ok((fits, finding))
    }
}

/// Physical order for assigning whole-board limits and any remaining space.
fn ordered_rows(rows: &[Row], include: impl Fn(&Row) -> bool) -> Vec<usize> {
    let mut order: Vec<_> = (0..rows.len()).filter(|&i| include(&rows[i])).collect();
    order.sort_by_key(|&i| {
        let track = &rows[i].track;
        let ends = [track.start, track.end].map(|at| (at.x_nm, at.y_nm));
        (ends[0].min(ends[1]), ends[0].max(ends[1]), track.layer)
    });
    order
}

/// Whole-board design check of the planned widths in `next`: the rows that cause new findings,
/// each with a width that does not and what the finding is about.
///
/// The starting board has none of these findings and the plan has all of them. So in a list of the
/// changed rows there is one that brings the first of them, and halving the list finds it. With
/// that row limited the search goes on behind it, until the whole list is free of findings.
/// One search takes at most 1 + log2([`MAX_SELECTION`]) checks to find a row, [`MAX_STEPS`] to undo
/// its steps and 24 for a partial fit, and limits each row at most once.
async fn gate_limits(
    gate: &mut DesignGate<'_>,
    next: &Arc<Project>,
    rows: &[Row],
    targets: &[Option<Target>],
    policy: &Policy<'_>,
    steps: bool,
) -> Result<Vec<(usize, i64, Stop)>, CommandError> {
    let findings = gate.new_findings(next).await?;
    if findings.is_empty() {
        return Ok(Vec::new());
    }
    let view = next.board_view(policy.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let baseline: Vec<_> = rows.iter().map(|row| if steps { row.retraced_nm } else { row.track.width_nm }).collect();
    let order = ordered_rows(rows, |row| row.width_nm != if steps { row.retraced_nm } else { row.track.width_nm });
    let total = order.len();
    let keys = findings.iter().map(|finding| finding.key.clone()).collect();
    let widths = rows.iter().map(|row| row.width_nm).collect();
    let mut culprits = Culprits { gate, snapshot: policy.snapshot, rows, order, baseline, widths, keys };
    let mut next_finding = findings.into_iter().next();
    let mut limits = Vec::new();
    let mut clean = 0;
    while let Some(mut finding) = next_finding.take() {
        let mut count = total;
        while count - clean > 1 {
            let middle = clean + (count - clean) / 2;
            match culprits.finding(middle).await? {
                Some(found) => (count, finding) = (middle, found),
                None => clean = middle,
            }
        }
        let i = culprits.order[count - 1];
        let minimum = targets[i].as_ref().map_or(0, |target| target.minimum);
        let (width_nm, finding) = culprits.fit(count, finding, minimum, policy.partial).await?;
        limits.push((i, width_nm, finding_stop(view, rows, i, &finding)));
        clean = count;
        if clean < total {
            next_finding = culprits.finding(total).await?;
        }
    }
    Ok(limits)
}

/// The rule behind a finding that row `i` causes, and the zone, pad or other object it is about.
fn finding_stop(view: BoardView<'_>, rows: &[Row], i: usize, finding: &NewFinding) -> Stop {
    finding_stop_at(view, rows, i, finding, |j| rows[j].width_nm)
}

/// [`finding_stop`] against explicit candidate widths, so a solo recheck treats only tracks that
/// actually moved in that candidate as changed.
fn finding_stop_at(view: BoardView<'_>, rows: &[Row], i: usize, finding: &NewFinding, width: impl Fn(usize) -> i64) -> Stop {
    let track = &rows[i].track;
    let reason = match finding.kind {
        None | Some(Kind::ZoneDisconnected) => "zone_connectivity",
        Some(Kind::ThermalSpokes) => "thermal_spokes",
        Some(Kind::ZoneFillUnavailable) => "zone_fill",
        Some(Kind::HoleToCopper) => "hole_to_copper",
        Some(Kind::ParallelRun) => "parallel_run",
        Some(Kind::SolderMaskBridge) => "solder_mask_bridge",
        Some(_) => "design_rule",
    };
    let blocker = match finding.kind {
        // The zone whose outline this track reaches, when several are involved.
        None | Some(Kind::ZoneDisconnected) => {
            let reached = |item: &&String| view.zones().iter().any(|zone| zone.id.to_string() == **item && reaches(zone, track));
            finding.items.iter().find(reached).or_else(|| finding.items.first())
        }
        // The zone comes first, then its pad.
        Some(Kind::ThermalSpokes) => finding.items.get(1),
        _ => {
            let changed: BTreeSet<_> =
                rows.iter().enumerate().filter(|&(j, row)| width(j) != row.track.width_nm).map(|(_, row)| row.track.id.to_string()).collect();
            let own = track.id.to_string();
            // A solo trial can change this track only in the candidate, not yet in `rows`.
            finding.items.iter().find(|item| **item != own && !changed.contains(*item)).or_else(|| finding.items.iter().find(|item| **item != own))
        }
    };
    Stop::new(reason, blocker.map(String::as_str))
}

/// Whether the boxes around a zone and a track on one of its layers meet.
fn reaches(zone: &Zone, track: &Track) -> bool {
    let span = |values: &mut dyn Iterator<Item = i64>| values.fold((i64::MAX, i64::MIN), |(low, high), value| (low.min(value), high.max(value)));
    let meet = |a: (i64, i64), b: (i64, i64)| a.0 <= b.1 && b.0 <= a.1;
    zone.layers.contains(&track.layer)
        && meet(span(&mut zone.points.iter().map(|at| at.x_nm)), span(&mut [track.start.x_nm, track.end.x_nm].into_iter()))
        && meet(span(&mut zone.points.iter().map(|at| at.y_nm)), span(&mut [track.start.y_nm, track.end.y_nm].into_iter()))
}

/// How the selected rows may change, from the request.
struct Policy<'a> {
    partial: bool,
    allow_shrink: bool,
    widen: Option<&'a Widen>,
    whole: bool,
    /// The board the request started from.
    snapshot: &'a Project,
    target: BoardTarget,
}

/// Recheck conditionally held rows against the settled overlay, and once whole-board checks
/// pass, also recheck Fixed attachment holds whose named blocking contact has grown and Fixed
/// clearance holds whose named blocking track has shrunk through ordinary replanning or cap
/// recovery. Rows that still cannot fit refresh their stop from the settled neighbours; rows
/// that now fit are released, and any unfixed selected contacts of a released shrinking row
/// retain at least their settled width as a floor when remaining room is redistributed.
async fn release_conditional(
    overlay: &Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    targets: &[Option<Target>],
    (holds, floors): (&mut [Hold], &mut [i64]),
    reconsider_fixed: bool,
) -> Result<bool, CommandError> {
    // A whole-board cap or rival hold can make an attachment or clearance loss look mandatory
    // before its supporting contact grows or blocking neighbour shrinks through ordinary
    // replanning or cap recovery. Only recheck Fixed holds whose named blocker actually moved in
    // the relieving direction, so symmetric mutual shrink-vs-shrink or growth pairs stay intact.
    let (grown, shrunk): (BTreeSet<&str>, BTreeSet<&str>) = if reconsider_fixed {
        let mut grown = BTreeSet::new();
        let mut shrunk = BTreeSet::new();
        for row in rows.iter() {
            if let Some(object) = around.query.objects().get(row.source) {
                if row.width_nm > row.track.width_nm {
                    grown.insert(object.name.as_str());
                } else if row.width_nm < row.track.width_nm {
                    shrunk.insert(object.name.as_str());
                }
            }
        }
        (grown, shrunk)
    } else {
        (BTreeSet::new(), BTreeSet::new())
    };
    let mut to_release = Vec::new();
    for i in 0..rows.len() {
        yield_unit().await;
        let relieved = reconsider_fixed
            && holds[i] == Hold::Fixed
            && rows[i].fixed.as_ref().is_some_and(|stop| match (stop.reason, stop.blocker.as_deref()) {
                ("attachment", Some(name)) => grown.contains(name),
                ("clearance", Some(name)) => shrunk.contains(name),
                _ => false,
            });
        if holds[i] != Hold::Conditional && !relieved {
            continue;
        }
        let Some(mut goal) = targets[i].clone() else {
            holds[i] = Hold::Fixed;
            continue;
        };
        if let Some((cap, stop)) = &rows[i].cap
            && *cap < goal.capped
        {
            goal.capped = *cap;
            goal.pad_stop = Some(stop.clone());
        }
        if goal.capped < goal.minimum {
            holds[i] = Hold::Fixed;
            continue;
        }
        let probe = rows[i].probe(overlay, around);
        let mut width = goal.capped;
        let blocker = match probe.clearance(goal.minimum, &rows[i].contacts)? {
            Some(stop) => Some(stop),
            None => {
                width = probe.largest_clear(goal.minimum, goal.capped, &rows[i].contacts)?.0;
                probe.retain_contacts(width, &rows[i].contacts)
            }
        };
        match blocker {
            Some(stop) => {
                rows[i].fixed = Some(stop.clone());
                rows[i].stop = Some(stop);
            }
            None => to_release.push((i, width < rows[i].track.width_nm)),
        }
    }
    if to_release.is_empty() {
        return Ok(false);
    }
    for &(i, shrinking) in &to_release {
        if !shrinking {
            continue;
        }
        for j in 0..rows.len() {
            if j != i
                && rows[j].fixed.is_none()
                && rows[j].width_nm > rows[j].track.width_nm
                && rows[i].contacts.sources.binary_search(&rows[j].source).is_ok()
            {
                floors[j] = floors[j].max(rows[j].width_nm);
            }
        }
    }
    for (i, _) in to_release {
        rows[i].fixed = None;
        holds[i] = if holds[i] == Hold::Fixed { Hold::Recovered } else { Hold::Released };
    }
    Ok(true)
}

/// Prefixes isolate whole-board findings but can omit a shrink that frees space. A common
/// parallel-run allowance can also leave room on one stretch. Try the next legal increment
/// against the complete, safe plan, then bisect any remaining room up to the original goal.
/// Only grow: existing contacts stay intact. Each accepted trial includes earlier gains.
async fn recover_growth(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    (rows, holds): (&mut [Row], &mut [Hold]),
    targets: &[Option<Target>],
    policy: &Policy<'_>,
    (guard, gate): (&mut Option<ParallelGuard<'_>>, &mut DesignGate<'_>),
    mut best: Option<Arc<Project>>,
) -> Result<Option<Arc<Project>>, CommandError> {
    for i in ordered_rows(rows, |row| row.cap.is_some()) {
        if matches!(holds[i], Hold::Permanent | Hold::Rival) {
            continue;
        }
        let Some(target) = &targets[i] else { continue };
        let row = &rows[i];
        if row.width_nm >= target.capped || row.width_nm < row.track.width_nm {
            continue;
        }
        let mut fits = row.width_nm;
        let mut fails = target.capped + 1;
        let mut stop = target.pad_stop.clone();
        let first_trial = (fits + 1).max(target.minimum);
        let mut trial = first_trial;
        let mut stop_is_design = false;
        while fits < trial && trial < fails {
            yield_unit().await;
            if let Some(reason) = row.probe(overlay, around).clearance(trial, &row.contacts)? {
                fails = trial;
                stop = Some(reason);
                stop_is_design = false;
            } else if let Some(reason) = match guard {
                Some(guard) => guard.trial_stop(rows, i, trial).await?,
                None => None,
            } {
                fails = trial;
                stop = Some(reason);
                stop_is_design = true;
            } else {
                let next = candidate(policy.snapshot, rows, |j| if j == i { trial } else { rows[j].width_nm })?
                    .ok_or_else(|| CommandError::Unavailable("Missing retrace trial.".into()))?;
                if let Some(finding) = gate.new_findings(&next).await?.first() {
                    let view = next.board_view(policy.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                    fails = trial;
                    stop = Some(finding_stop(view, rows, i, finding));
                    stop_is_design = true;
                } else {
                    fits = trial;
                    best = Some(next);
                }
            }
            trial = (fits + (fails - fits) / 2).max(target.minimum);
        }
        if fits > row.width_nm {
            rows[i].install(overlay, fits)?;
            let widths = stop_is_design.then(|| rows.iter().map(|row| row.width_nm).collect());
            let row = &mut rows[i];
            if row.fixed.is_some() {
                row.fixed = None;
                holds[i] = Hold::Recovered;
            }
            row.cap = stop.clone().map(|reason| (fits, reason));
            row.cap_widths = widths;
            row.narrowed = stop.clone().map(|reason| (fits, reason));
            row.stop = stop;
        } else if let Some(fresh) = stop
            && let Some((_, prior)) = &rows[i].cap
            && *prior != fresh
        {
            let keep_prior = if let Some(recorded_widths) = rows[i].cap_widths.clone() {
                let prior = prior.clone();
                if let Some(verified) = design_stop_still_holds(rows, (i, first_trial), (&recorded_widths, &prior), policy, (guard, gate)).await? {
                    rows[i].cap_widths = Some(verified);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !keep_prior {
                let widths = stop_is_design.then(|| rows.iter().map(|row| row.width_nm).collect());
                let row = &mut rows[i];
                row.cap = Some((fits, fresh.clone()));
                row.cap_widths = widths;
                if row.fixed.is_some() {
                    row.fixed = Some(fresh.clone());
                }
                if row.narrowed.is_some() {
                    row.narrowed = Some((fits, fresh.clone()));
                }
                row.stop = Some(fresh);
            }
        }
    }
    Ok(best)
}

/// Parallel competition is provisional for this set of goals, not a lasting cap. Discard it
/// whenever the design gate holds or releases a row. Between retries that pin a new shrink,
/// each rejection removes at least one growth. With S shrinks and G growths this takes at most
/// (S + 1) * (G + 1) local plans, even if successive shrinks lift different stops on one row.
async fn exact_with_parallel(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    goals: &mut [Option<Target>],
    guard: &mut Option<ParallelGuard<'_>>,
) -> Result<(), CommandError> {
    let Some(guard) = guard else { return exact(overlay, around, rows, goals).await };
    for (i, _, stop) in guard.exact_limits(rows, ExactTrial::Optimistic(goals)).await? {
        goals[i] = None;
        rows[i].stop = Some(stop);
    }
    let mut provisional: Vec<Option<(Target, Vec<i64>, Stop)>> = vec![None; rows.len()];
    let mut pinned = vec![false; rows.len()];
    loop {
        exact(overlay, around, rows, goals).await?;
        let shrink_blocked = rows.iter().zip(goals.iter()).any(|(row, goal)| {
            goal.as_ref().is_some_and(|goal| goal.pad_stop.is_none()) && row.preferred < row.track.width_nm && row.width_nm > row.preferred
        });
        for row in rows.iter_mut() {
            row.retraced_nm = row.width_nm;
        }
        let mut limits = if shrink_blocked { guard.exact_limits(rows, ExactTrial::Surviving(goals, &pinned)).await? } else { Vec::new() };
        if limits.is_empty() {
            limits = guard.exact_limits(rows, ExactTrial::Preferred(&pinned)).await?;
        }
        if limits.is_empty() {
            let mut to_reinstate = Vec::new();
            for i in ordered_rows(rows, |row| row.width_nm != row.preferred) {
                let Some((target, recorded_widths, recorded_stop)) = provisional[i].take() else { continue };
                // Dropping a competing growth is not a shrink: genuine rivals must stay symmetric.
                if rows.iter().zip(&recorded_widths).enumerate().all(|(j, (row, &then))| pinned[j] || row.width_nm >= then.min(row.track.width_nm)) {
                    provisional[i] = Some((target, recorded_widths, recorded_stop));
                    continue;
                }
                let checked: Vec<i64> = rows.iter().zip(&recorded_widths).map(|(row, &then)| row.width_nm.min(then)).collect();
                if guard.has_trial_stop(rows, &checked, i, rows[i].preferred, &recorded_stop).await? {
                    provisional[i] = Some((target, checked, recorded_stop));
                    continue;
                }
                // A solo clearance test here would miss cycles where growth supports the
                // very shrink needed to free its clearance. Retry those goals together.
                to_reinstate.push((i, target));
            }
            if !to_reinstate.is_empty() {
                for ((row, goal), is_pinned) in rows.iter_mut().zip(goals.iter_mut()).zip(pinned.iter_mut()) {
                    if goal.is_some() && row.width_nm == row.preferred {
                        *is_pinned = true;
                        *goal = None;
                    }
                }
                for (i, target) in to_reinstate {
                    goals[i] = Some(target);
                    rows[i].stop = None;
                }
                continue;
            }
            return Ok(());
        }
        let recorded_widths: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
        for (row, goal) in rows.iter_mut().zip(goals.iter()) {
            if goal.is_some() {
                yield_unit().await;
                row.reset(overlay)?;
            }
        }
        for (i, _, stop) in limits {
            if let Some(target) = goals[i].take() {
                provisional[i] = Some((target, recorded_widths.clone(), stop.clone()));
            }
            rows[i].stop = Some(stop);
        }
    }
}

/// Test a single change against the other settled widths, including waived parallel runs.
async fn design_stop(
    rows: &[Row],
    i: usize,
    trial: i64,
    policy: &Policy<'_>,
    guard: &mut Option<ParallelGuard<'_>>,
    gate: &mut DesignGate<'_>,
) -> Result<Option<Stop>, CommandError> {
    if let Some(guard) = guard
        && let Some(reason) = guard.trial_stop(rows, i, trial).await?
    {
        return Ok(Some(reason));
    }
    let next = candidate(policy.snapshot, rows, |j| if j == i { trial } else { rows[j].width_nm })?
        .ok_or_else(|| CommandError::Unavailable("Missing retrace rival trial.".into()))?;
    let Some(finding) = gate.new_findings(&next).await?.into_iter().next() else { return Ok(None) };
    let view = next.board_view(policy.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    Ok(Some(finding_stop(view, rows, i, &finding)))
}

/// Tracks rival minimum evaluations across `plan` passes so board-dependent solo failures are
/// reconsidered when the surviving board changes, without spinning on unchanged boards or
/// overwriting a still-valid independent design stop with a later rival's clearance.
struct RivalState {
    last: Option<(Vec<i64>, Vec<bool>)>,
    design_stops: Vec<Option<(Vec<i64>, Stop)>>,
}

/// Whether a previously recorded solo design stop still holds at `trial` on the current safe board,
/// returning the widths it was verified against. Clamps later rival growth to `recorded_widths` so
/// a newly grown neighbour cannot short to `i` or introduce unrelated conflicts while rechecking
/// whether `recorded` survived every shrink on the current board.
async fn design_stop_still_holds(
    rows: &[Row],
    (i, trial): (usize, i64),
    (recorded_widths, recorded): (&[i64], &Stop),
    policy: &Policy<'_>,
    (guard, gate): (&mut Option<ParallelGuard<'_>>, &mut DesignGate<'_>),
) -> Result<Option<Vec<i64>>, CommandError> {
    if rows.iter().zip(recorded_widths).all(|(row, &then)| row.width_nm >= then) {
        return Ok(Some(recorded_widths.to_vec()));
    }
    let checked: Vec<i64> = rows.iter().zip(recorded_widths).map(|(row, &then)| row.width_nm.min(then)).collect();
    if recorded.reason == "parallel_run"
        && let Some(guard) = guard
    {
        let holds = guard.has_trial_stop(rows, &checked, i, trial, recorded).await?;
        return Ok(holds.then_some(checked));
    }
    let next = candidate(policy.snapshot, rows, |j| if j == i { trial } else { checked[j] })?
        .ok_or_else(|| CommandError::Unavailable("Missing retrace rival trial.".into()))?;
    let view = next.board_view(policy.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let holds = gate.new_findings(&next).await?.iter().any(|finding| finding_stop_at(view, rows, i, finding, |j| checked[j]) == *recorded);
    Ok(holds.then_some(checked))
}

/// A raised minimum that fails the design check on its own cannot veto a neighbour.
/// Test rivals against the same safe board, then install only viable minima together
/// to keep genuine competition symmetric. Release unopposed rows for a full replan.
async fn reconsider_minima(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    (rows, holds, state): (&mut [Row], &mut [Hold], &mut RivalState),
    targets: &[Option<Target>],
    policy: &Policy<'_>,
    (guard, gate): (&mut Option<ParallelGuard<'_>>, &mut DesignGate<'_>),
) -> Result<bool, CommandError> {
    let rivals: Vec<bool> = holds.iter().map(|&hold| hold == Hold::Rival).collect();
    if !rivals.iter().any(|&is_rival| is_rival) {
        return Ok(false);
    }
    let widths: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
    // Skip rechecking when the settled board is unchanged and no new rival joined: every
    // surviving rival already has its stop from `last_widths` and cannot become unopposed.
    if let Some((last_widths, last_rivals)) = &state.last
        && *last_widths == widths
        && rivals.iter().zip(last_rivals).all(|(&now, &was)| !now || was)
    {
        return Ok(false);
    }
    let mut viable = Vec::new();
    for (i, &is_rival) in rivals.iter().enumerate() {
        if !is_rival {
            continue;
        }
        yield_unit().await;
        let Some(target) = &targets[i] else { continue };
        let minimum = target.minimum;
        let row = &rows[i];
        let stop = match row.probe(overlay, around).clearance(minimum, &row.contacts)? {
            // Another rival's growth can release a held shrink and clear this minimum.
            // Keep a still-valid independent design stop over a later rival's clearance.
            Some(local_stop) => {
                if let Some((recorded_widths, recorded_stop)) = state.design_stops[i].take() {
                    if let Some(verified) =
                        design_stop_still_holds(rows, (i, minimum), (&recorded_widths, &recorded_stop), policy, (guard, gate)).await?
                    {
                        state.design_stops[i] = Some((verified, recorded_stop.clone()));
                        recorded_stop
                    } else {
                        local_stop
                    }
                } else {
                    local_stop
                }
            }
            None => {
                let stop = if let Some((recorded_widths, recorded_stop)) = &state.design_stops[i]
                    && *recorded_widths == widths
                {
                    Some(recorded_stop.clone())
                } else {
                    design_stop(rows, i, minimum, policy, guard, gate).await?
                };
                match stop {
                    None => {
                        state.design_stops[i] = None;
                        viable.push((i, minimum));
                        continue;
                    }
                    // Keep board-dependent solo failures eligible for reconsideration when the
                    // surviving board changes (for example after a dependent shrink).
                    Some(design) => {
                        state.design_stops[i] = Some((widths.clone(), design.clone()));
                        design
                    }
                }
            }
        };
        rows[i].fixed = Some(stop.clone());
        rows[i].stop = Some(stop);
    }
    for &(i, minimum) in &viable {
        yield_unit().await;
        rows[i].install(overlay, minimum)?;
    }
    let mut released = false;
    for &(i, minimum) in &viable {
        yield_unit().await;
        let row = &mut rows[i];
        row.fixed = row.probe(overlay, around).clearance(minimum, &row.contacts)?;
        row.stop = row.fixed.clone();
        if row.fixed.is_none() {
            holds[i] = Hold::Recovered;
            released = true;
        }
    }
    for (i, _) in viable {
        yield_unit().await;
        rows[i].install(overlay, rows[i].track.width_nm)?;
    }
    state.last = Some((widths, rivals));
    Ok(released)
}

/// Try each missed exact target against the same safe plan. A prefix finding can disappear
/// with a later shrink in place. Release such holds before pruning independently blocked
/// rivals. In either case replan the whole set: a recovered growth can support a shrink and
/// removing one rival can dissolve a joint parallel veto. Never choose between viable rivals.
async fn reconsider_exact(
    overlay: &Overlay<'_>,
    around: &Surroundings<'_>,
    (rows, holds): (&mut [Row], &mut [Hold]),
    targets: &[Option<Target>],
    policy: &Policy<'_>,
    (guard, gate): (&mut Option<ParallelGuard<'_>>, &mut DesignGate<'_>),
) -> Result<bool, CommandError> {
    let mut blocked = Vec::new();
    let mut released = false;
    for i in ordered_rows(rows, |row| row.width_nm != row.preferred) {
        if holds[i] == Hold::Permanent {
            continue;
        }
        let Some(target) = &targets[i] else { continue };
        if target.pad_stop.is_some() {
            continue;
        }
        yield_unit().await;
        let row = &rows[i];
        let trial = row.preferred;
        let probe = row.probe(overlay, around);
        if let Some(local) = probe.clearance(trial, &row.contacts)? {
            if holds[i] == Hold::Fixed
                && let Some(recorded_widths) = row.cap_widths.clone()
                && let Some(recorded_stop) = row.stop.clone()
                && design_stop_still_holds(rows, (i, trial), (&recorded_widths, &recorded_stop), policy, (guard, gate)).await?.is_none()
            {
                rows[i].fixed = Some(local.clone());
                rows[i].stop = Some(local);
            }
            continue;
        }
        if trial < row.track.width_nm && probe.shrink_stop(trial, &row.contacts).is_some() {
            continue;
        }
        let stop = design_stop(rows, i, trial, policy, guard, gate).await?;
        match (holds[i], stop) {
            (Hold::Fixed, None) => {
                rows[i].fixed = None;
                rows[i].cap = None;
                rows[i].cap_widths = None;
                holds[i] = Hold::Recovered;
                released = true;
            }
            (Hold::Initial | Hold::Recovered, Some(stop)) => blocked.push((i, stop)),
            _ => {}
        }
    }
    if released || blocked.is_empty() {
        return Ok(released);
    }
    let widths: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
    for (i, stop) in blocked {
        let width_nm = rows[i].track.width_nm;
        rows[i].limit(width_nm, stop, targets[i].as_ref(), true, widths.clone());
        holds[i] = match holds[i] {
            Hold::Initial | Hold::Released => Hold::Fixed,
            Hold::Recovered => Hold::Permanent,
            other => other,
        };
    }
    Ok(true)
}

/// Every row can still be planned, except protected ones and those without a legal width.
fn initial_holds(rows: &[Row]) -> Vec<Hold> {
    rows.iter().map(|row| if row.protected || row.fixed.is_some() { Hold::Permanent } else { Hold::Initial }).collect()
}

/// What limits a row at the end of a planning round.
struct Outcome {
    stop: Option<Stop>,
    fixed: Option<Stop>,
    cap: Option<(i64, Stop)>,
    narrowed: Option<(i64, Stop)>,
}

impl Outcome {
    fn of(row: &Row) -> Self {
        Self { stop: row.stop.clone(), fixed: row.fixed.clone(), cap: row.cap.clone(), narrowed: row.narrowed.clone() }
    }

    fn restore(self, row: &mut Row) {
        row.stop = self.stop;
        row.fixed = self.fixed;
        row.cap = self.cap;
        row.narrowed = self.narrowed;
    }
}

/// Plan all rows until nothing objects. A row without a legal width keeps its original one, a row
/// that breaks a whole-board rule gets a cap or keeps its original width too, and the others are
/// planned again from the start around it. Provisional shared-growth attachment holds are
/// rechecked against the settled neighbours and released with supporting contact floors when they
/// now fit. Every non-returning pass advances at least one row's monotone [`Hold`] state (at most
/// 5 steps per row) or consumes one of [`MAX_LIMIT_PASSES`], so there are at most
/// `5 * MAX_SELECTION + MAX_LIMIT_PASSES + 1` passes in a round.
///
/// A width accepted late in a round can lift a stop that held a whole set of dependent tracks, which
/// no single-track recheck finds. So a round that changed something is followed by another one from
/// its result, as if the command were run again, until nothing more changes. Accepted widths are then
/// the starting point: they never compete with the tracks still waiting. Every exact round that
/// continues brings another row to its preferred width, so there are at most `MAX_SELECTION + 1`
/// rounds; a partial fit can gain ever smaller amounts and stops after [`MAX_PARTIAL_ROUNDS`].
async fn plan(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    targets: &[Option<Target>],
    request: &Policy<'_>,
    guard: &mut Option<ParallelGuard<'_>>,
    gate: &mut DesignGate<'_>,
) -> Result<Option<Arc<Project>>, CommandError> {
    let mut wanted = targets.to_vec();
    let starting: Vec<_> = rows.iter().map(|row| (row.track.width_nm, row.fixed.clone())).collect();
    let mut starting_runs = None;
    let mut base: Option<Arc<Project>> = None;
    let mut outcome: Option<Vec<Outcome>> = None;
    let mut rounds = 0;
    let mut holds = initial_holds(rows);
    let mut floors = vec![0_i64; rows.len()];
    let mut rivals = RivalState { last: None, design_stops: vec![None; rows.len()] };
    let mut limit_passes = 0;
    loop {
        let policy = &Policy {
            partial: request.partial,
            allow_shrink: request.allow_shrink,
            widen: request.widen,
            whole: request.whole,
            snapshot: base.as_deref().unwrap_or(request.snapshot),
            target: request.target,
        };
        for row in rows.iter_mut() {
            yield_unit().await;
            row.reset(overlay)?;
        }
        let mut goals: Vec<_> = rows.iter().zip(&wanted).map(|(row, target)| row.goal(target.as_ref())).collect();
        if policy.partial {
            match retrace(overlay, around, rows, &goals, &floors).await? {
                Unfit::None => {}
                Unfit::Mandatory(unfit) => {
                    let provisional = holds.contains(&Hold::Conditional);
                    for (i, stop) in unfit {
                        rows[i].fixed = Some(stop);
                        holds[i] = match holds[i] {
                            Hold::Initial if provisional => Hold::Conditional,
                            Hold::Initial | Hold::Released => Hold::Fixed,
                            Hold::Recovered => Hold::Permanent,
                            other => other,
                        };
                    }
                    continue;
                }
                Unfit::JointMinimum(unfit) => {
                    for (i, stop) in unfit {
                        rows[i].fixed = Some(stop);
                        holds[i] = if holds[i] == Hold::Recovered {
                            Hold::Permanent
                        } else if goals[i].as_ref().is_some_and(|goal| goal.minimum > rows[i].track.width_nm) {
                            Hold::Rival
                        } else {
                            Hold::Fixed
                        };
                    }
                    continue;
                }
                Unfit::Provisional(unfit) => {
                    for (i, stop) in unfit {
                        rows[i].fixed = Some(stop);
                        holds[i] = match holds[i] {
                            Hold::Initial => Hold::Conditional,
                            Hold::Released => Hold::Fixed,
                            Hold::Recovered => Hold::Permanent,
                            other => other,
                        };
                    }
                    continue;
                }
            }
            for row in rows.iter_mut() {
                row.retraced_nm = row.width_nm;
            }
            if release_conditional(overlay, around, rows, &wanted, (&mut holds, &mut floors), false).await? {
                continue;
            }
        } else {
            exact_with_parallel(overlay, around, rows, &mut goals, guard).await?;
        }
        let last = limit_passes >= MAX_LIMIT_PASSES;
        limit_passes += 1;
        if policy.partial
            && let Some(guard) = guard
        {
            let limits = guard.partial_limits(rows).await?;
            if !limits.is_empty() {
                let widths: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
                for (i, width_nm, stop) in limits {
                    rows[i].limit(width_nm, stop, wanted[i].as_ref(), last, widths.clone());
                    if rows[i].fixed.is_some() {
                        holds[i] = match holds[i] {
                            Hold::Initial | Hold::Released => Hold::Fixed,
                            Hold::Recovered => Hold::Permanent,
                            other => other,
                        };
                    }
                }
                continue;
            }
        }
        let next = candidate(policy.snapshot, rows, |i| rows[i].width_nm)?;
        let limits = match &next {
            Some(next) => gate_limits(gate, next, rows, &wanted, policy, false).await?,
            None => Vec::new(),
        };
        if limits.is_empty() {
            let best = if policy.partial {
                let mut best = next;
                if limit_passes > 1 {
                    best = recover_growth(overlay, around, (rows, &mut holds), &wanted, policy, (guard, gate), best).await?;
                }
                if release_conditional(overlay, around, rows, &wanted, (&mut holds, &mut floors), true).await? {
                    continue;
                }
                if reconsider_minima(overlay, around, (rows, &mut holds, &mut rivals), &wanted, policy, (guard, gate)).await? {
                    continue;
                }
                best
            } else {
                if reconsider_exact(overlay, around, (rows, &mut holds), &wanted, policy, (guard, gate)).await? {
                    continue;
                }
                next
            };
            if let Some(best) = best {
                rounds += 1;
                base = Some(best);
                outcome = Some(rows.iter().map(Outcome::of).collect());
                let waiting = rows
                    .iter()
                    .zip(&wanted)
                    .any(|(row, target)| target.as_ref().is_some_and(|t| t.capped != row.width_nm && (request.partial || t.pad_stop.is_none())));
                if waiting && (!request.partial || rounds < MAX_PARTIAL_ROUNDS) {
                    if let Some(guard) = guard {
                        let widths: Vec<_> = rows.iter().map(|row| (row.track.id, row.width_nm)).collect();
                        let settled = guard.runs(&widths).await?;
                        let before = std::mem::replace(&mut guard.before, settled);
                        starting_runs.get_or_insert(before);
                    }
                    for ((row, target), (_, fixed)) in rows.iter_mut().zip(&mut wanted).zip(&starting) {
                        row.track.width_nm = row.width_nm;
                        row.fixed = fixed.clone();
                        row.cap = None;
                        row.cap_widths = None;
                        if !request.allow_shrink
                            && let Some(target) = target
                        {
                            target.minimum = target.minimum.max(row.width_nm);
                        }
                    }
                    holds = initial_holds(rows);
                    floors.fill(0);
                    rivals = RivalState { last: None, design_stops: vec![None; rows.len()] };
                    limit_passes = 0;
                    continue;
                }
            }
            // Report against the board the request started from, with the stops of the last round
            // that changed something: a round without changes only confirms them.
            for (row, (width_nm, _)) in rows.iter_mut().zip(&starting) {
                row.track.width_nm = *width_nm;
                row.retraced_nm = row.width_nm;
            }
            for (row, outcome) in rows.iter_mut().zip(outcome.into_iter().flatten()) {
                outcome.restore(row);
            }
            if let (Some(guard), Some(before)) = (guard.as_mut(), starting_runs) {
                guard.before = before;
            }
            let Some(spec) = request.widen else {
                return Ok(base);
            };
            return plan_steps(overlay, around, rows, targets, request, spec, guard, gate, base).await;
        }
        let widths: Vec<i64> = rows.iter().map(|row| row.width_nm).collect();
        for (i, width_nm, stop) in limits {
            let hold = last || width_nm == rows[i].track.width_nm;
            rows[i].limit(width_nm, stop, wanted[i].as_ref(), hold, widths.clone());
            if rows[i].fixed.is_some() {
                holds[i] = match holds[i] {
                    Hold::Initial | Hold::Released => Hold::Fixed,
                    Hold::Recovered => Hold::Permanent,
                    other => other,
                };
            }
        }
    }
}

/// Try optional widening steps on top of the already whole-board-safe retraced widths.
/// Each rejected pass strictly lowers at least one row's monotone step cap toward its safe
/// `retraced_nm`, so this runs at most `MAX_STEPS * rows.len() + 1` passes and never sacrifices
/// a validated retraced width.
#[allow(clippy::too_many_arguments)]
async fn plan_steps(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    targets: &[Option<Target>],
    policy: &Policy<'_>,
    spec: &Widen,
    guard: &mut Option<ParallelGuard<'_>>,
    gate: &mut DesignGate<'_>,
    best: Option<Arc<Project>>,
) -> Result<Option<Arc<Project>>, CommandError> {
    let retraced_stops: Vec<_> = rows.iter().map(|row| row.stop.clone()).collect();
    let max_passes = MAX_STEPS * rows.len();
    let mut passes = 0;
    loop {
        for (row, stop) in rows.iter_mut().zip(&retraced_stops) {
            yield_unit().await;
            row.install(overlay, row.retraced_nm)?;
            row.steps_taken_nm.clear();
            row.stop = stop.clone();
        }
        widen(overlay, around, rows, spec, policy.whole).await?;
        if rows.iter().all(|row| row.width_nm == row.retraced_nm) {
            return Ok(best);
        }
        let exhausted = passes >= max_passes;
        passes += 1;
        if let Some(guard) = guard {
            let limits = guard.exact_limits(rows, ExactTrial::Steps).await?;
            if !limits.is_empty() {
                for (i, width_nm, stop) in limits {
                    let cap = if exhausted { rows[i].retraced_nm } else { width_nm.max(rows[i].retraced_nm) };
                    rows[i].cap = Some((cap, stop));
                }
                continue;
            }
        }
        let next = candidate(policy.snapshot, rows, |i| rows[i].width_nm)?;
        let limits = match &next {
            Some(next) => gate_limits(gate, next, rows, targets, policy, true).await?,
            None => Vec::new(),
        };
        if limits.is_empty() {
            return Ok(next);
        }
        for (i, width_nm, stop) in limits {
            let cap = if exhausted { rows[i].retraced_nm } else { width_nm.max(rows[i].retraced_nm) };
            rows[i].cap = Some((cap, stop));
        }
    }
}

/// Rebuild the proposal before accepting any selected changes. Restore excluded widths on
/// the overlay first, then check the complete remaining combination without replanning it.
async fn review(
    overlay: &mut Overlay<'_>,
    around: &Surroundings<'_>,
    rows: &mut [Row],
    params: &Value,
    revision: u64,
) -> Result<Value, CommandError> {
    let mut changes = serde_json::Map::new();
    for row in rows.iter().filter(|row| row.width_nm != row.track.width_nm) {
        changes.insert(
            row.track.id.to_string(),
            json!({"revision":revision,"old_width_nm":row.track.width_nm,
            "requested_width_nm":row.preferred,"new_width_nm":row.width_nm}),
        );
    }
    if params["dry_run"] == true {
        if params.get("reviewed").is_some() {
            return Err(CommandError::InvalidParams("Omit reviewed when requesting a preview.".into()));
        }
    } else {
        let reviewed =
            params["reviewed"].as_object().ok_or_else(|| CommandError::InvalidParams("Preview with dry_run and supply reviewed changes.".into()))?;
        if reviewed.iter().any(|(id, change)| changes.get(id) != Some(change)) {
            return Err(CommandError::InvalidParams("Reviewed widths or revision do not match the current preview.".into()));
        }
        for row in rows.iter_mut() {
            yield_unit().await;
            if row.width_nm != row.track.width_nm && !reviewed.contains_key(&row.track.id.to_string()) {
                row.install(overlay, row.track.width_nm)?;
                row.stop = Some(Stop::new("excluded", None));
                row.steps_taken_nm.clear();
                row.narrowed = None;
            }
        }
        changes.retain(|id, _| reviewed.contains_key(id));
    }
    for row in rows.iter().filter(|row| row.width_nm != row.track.width_nm) {
        yield_unit().await;
        let probe = row.probe(overlay, around);
        if let Some(stop) = probe.clearance(row.width_nm, &row.contacts)?.or_else(|| probe.retain_contacts(row.width_nm, &row.contacts)) {
            return Err(CommandError::InvalidParams(format!(
                "Reviewed set is unsafe at {}: {} {}",
                row.track.id,
                stop.reason,
                stop.blocker.unwrap_or_default()
            )));
        }
    }
    Ok(Value::Object(changes))
}

/// Result of a completed retrace preparation, ready for shared validation and atomic commit.
pub(super) struct PreparedRetrace {
    pub(super) candidate: Option<Project>,
    pub(super) report: Value,
}

/// Resumable planner for `pcb.retrace_tracks`. Dropping the planner cancels remaining work
/// cleanly without changing the board, revision or undo history.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = Result<PreparedRetrace, CommandError>> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture immutable inputs and a prepared clearance query; planning advances per `step`.
    pub(super) fn new(
        source: Source,
        query: Arc<ClearanceQuery>,
        params: Arc<Value>,
        report_budget: usize,
        canceled: Arc<AtomicBool>,
        host: HostFill,
    ) -> Self {
        Self { work: Box::pin(async move { prepare(&source, &query, &params, report_budget, &canceled, &host).await }), completed: 0 }
    }

    /// Consume at most `budget` logical units, keeping overlay and round state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Result<PreparedRetrace, CommandError>> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Completed planning units for progress reporting.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

/// Plan fixed-centerline rule retracing and optional widening against one immutable snapshot
/// and prepared clearance query, yielding regularly for responsive cancellation.
async fn prepare(
    source: &Source,
    query: &ClearanceQuery,
    params: &Value,
    report_budget: usize,
    canceled: &AtomicBool,
    host: &HostFill,
) -> Result<PreparedRetrace, CommandError> {
    let snapshot = &source.snapshot;
    let target = source.target;
    let revision = source.revision;
    let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("Unknown board".into()))?;
    let mut memberships = BTreeSet::new();
    let all = params["all_routes"] == true;
    let mut selected = match (params.get("tracks"), params.get("target"), params.get("targets"), params.get("all_routes")) {
        (Some(_), None, None, None) => super::ids(params, "tracks", |id| view.tracks().binary_search_by_key(id, |track| track.id).is_ok())?,
        (None, Some(_), None, None) | (None, None, Some(_), None) => {
            for value in params.get("target").into_iter().chain(params["targets"].as_array().into_iter().flatten()) {
                yield_unit().await;
                let net = crate::nets::ClassTarget::parse(value)?;
                let (membership, _) = crate::board::power::resolve_net_membership(snapshot, view, &net)?;
                memberships.insert(membership);
            }
            BTreeSet::new()
        }
        (None, None, None, Some(_)) if all => BTreeSet::new(),
        _ => return Err(CommandError::InvalidParams("give tracks, target, targets or all_routes: true".into())),
    };
    let allow_shrink = params["match_preferred"] == true;
    let partial = params["largest_fit"] == true;
    let reserved = super::straighten::Reserved::for_cleanup(snapshot, view, query)?;
    let mut spec: Option<Widen> = params.get("widen").map(parse_widen).transpose().map_err(CommandError::InvalidParams)?;
    let mut sorted = false;
    if let Some(spec) = &mut spec {
        for (layer, steps) in &mut spec.steps_nm {
            if !view.layers().iter().any(|item| item.id == *layer && item.purpose == crate::board::setup::LayerPurpose::Copper) {
                return Err(CommandError::InvalidParams(format!("{layer} is not a copper layer on this board.")));
            }
            sorted |= !steps.is_sorted();
            steps.sort_unstable();
        }
    }

    let rules = query.authority().rules().values;
    let policies = query.authority().class_rules();
    let mut sources = BTreeMap::new();
    for (index, item) in query.objects().iter().enumerate() {
        if index & 63 == 0 {
            yield_unit().await;
        }
        if item.kind == ObjectKind::Track
            && let Ok(id) = Uuid::parse_str(&item.name)
            && (all || selected.contains(&id) || item.intended_nets.iter().any(|net| memberships.contains(net)))
        {
            selected.insert(id);
            if selected.len() > MAX_SELECTION {
                break;
            }
            sources.insert(id, index);
        }
    }
    if selected.is_empty() || selected.len() > MAX_SELECTION {
        return Err(CommandError::InvalidParams(format!("Select 1 to {MAX_SELECTION} straight track segments.")));
    }
    let mut overlay = query.overlay();
    let around = Surroundings { query, outline: view.outline_edges(), drills: Drills::new(view, query) };
    let mut rows = Vec::with_capacity(selected.len());
    let mut targets = Vec::with_capacity(selected.len());
    for id in &selected {
        yield_unit().await;
        let Ok(pos) = view.tracks().binary_search_by_key(id, |track| track.id) else {
            return Err(CommandError::InvalidParams("tracks must be unique IDs of existing board items".into()));
        };
        let track = &view.tracks()[pos];
        let Some(&source) = sources.get(&track.id) else { return Err(CommandError::Unavailable("Track contour unavailable.".into())) };
        let policy = policies.and_then(|p| p.rules_for(&query.objects()[source].name));
        let hard = policy.map_or(rules, |p| p.hard_values(rules));
        let minimum = hard.min_track_width_nm.max(MIN_WIDTH_NM);
        let preferred = policy.map_or(Ok(rules.preferred_track_width_nm), |p| p.track_width(None))?;
        let protected = if track.locked { Some("locked") } else { reserved.reason(&query.objects()[source]) };
        let fixed = protected.map(|reason| Stop::new(reason, None));
        let contacts = Contacts::capture(query, source, track)?;
        let mut row = Row {
            track: track.clone(),
            source,
            width_nm: track.width_nm,
            preferred,
            edge_nm: hard.edge_clearance_nm,
            contacts,
            narrowed: None,
            steps_taken_nm: Vec::new(),
            retraced_nm: track.width_nm,
            stop: fixed.clone(),
            protected: fixed.is_some(),
            fixed,
            cap: None,
            cap_widths: None,
        };
        // Skipping a shrink is not a safety stop: a later explicit step may still widen this run.
        let target_rule = if row.stop.is_some() || (!allow_shrink && track.width_nm > preferred) {
            None
        } else {
            let (capped, pad_stop) = match &row.contacts.land_cap {
                Some((cap, land)) if *cap < preferred => (*cap, Some(Stop::new("pad_limit", Some(land)))),
                _ => (preferred, None),
            };
            // No width meets the rules here, or only a narrowing nobody asked for would.
            if capped < minimum || (!allow_shrink && capped < track.width_nm) {
                row.fixed = Some(pad_stop.unwrap_or_else(|| Stop::new("minimum_width", None)));
                None
            } else {
                Some(Target { minimum: if allow_shrink { minimum } else { minimum.max(track.width_nm) }, capped, pad_stop })
            }
        };
        rows.push(row);
        targets.push(target_rule);
    }
    let policy = Policy { partial, allow_shrink, widen: spec.as_ref(), whole: params["widen_scope"] == "whole_track", snapshot, target };
    let mut guard = ParallelGuard::new(source, query).await?;
    let mut gate = DesignGate::new(source, canceled, host, "Retracing was canceled.");
    let planned = plan(&mut overlay, &around, &mut rows, &targets, &policy, &mut guard, &mut gate).await?;
    if partial {
        // Rows kept at their original width are limited sites too, except protected routing.
        for row in rows.iter_mut().filter(|row| row.narrowed.is_none() && !row.protected) {
            row.narrowed = row.fixed.clone().map(|stop| (row.width_nm, stop));
        }
    }
    let proposed = rows.iter().filter(|r| r.width_nm != r.track.width_nm).count();
    let changes = review(&mut overlay, &around, &mut rows, params, revision).await?;
    let changed: BTreeMap<_, _> = rows.iter().filter(|r| r.width_nm != r.track.width_nm).map(|r| (r.track.id, r.width_nm)).collect();
    let narrowings: Vec<_> = rows
        .iter()
        .filter_map(|r| {
            r.narrowed.as_ref().map(|(width, stop)| json!({"track":r.track.id,"preferred_nm":r.preferred,"retrace_width_nm":width,"stop":stop}))
        })
        .collect();
    let segments: Vec<_> = rows
        .iter()
        .map(|r| {
            let kept_wider = !allow_shrink && r.track.width_nm > r.preferred && r.steps_taken_nm.is_empty();
            let reason = if kept_wider { "widen_only" } else { "last_step" };
            json!({"track":r.track.id,"layer":r.track.layer,"start":r.track.start,"end":r.track.end,
            "old_width_nm":r.track.width_nm,"requested_width_nm":r.preferred,"new_width_nm":r.width_nm,"narrowed":r.width_nm < r.track.width_nm,
        "steps_taken_nm":r.steps_taken_nm,"stop":r.stop.clone().unwrap_or_else(|| Stop::new(reason, None))})
        })
        .collect();
    let locked: Vec<_> = rows.iter().filter(|r| r.track.locked).map(|r| r.track.id).collect();
    let report = json!({"board":target.board,"changed":!changed.is_empty(),"locked_count":locked.len(),"locked":locked,
        "changes":changes,"steps_sorted":sorted,"narrowed":narrowings,"segments":segments});
    yield_unit().await;
    if !report_fits(&report, report_budget) {
        return Err(CommandError::CapExceeded("Retrace report exceeds 1 MiB; select fewer tracks.".into()));
    }
    // The full proposal passed the whole-board design check; a reviewed subset is another board
    // and must pass it as submitted. Both full and reduced selections pass the raw parallel guard.
    let candidate = if changed.len() == proposed { planned } else { candidate(snapshot, &rows, |i| rows[i].width_nm)? };
    if let Some(next) = &candidate {
        if let Some(guard) = &mut guard
            && let Some(message) = guard.violation(&rows).await?
        {
            return Err(CommandError::InvalidParams(format!("Reviewed set is unsafe: {message}")));
        }
        if changed.len() != proposed
            && let Some(finding) = gate.new_findings(next).await?.first()
        {
            return Err(finding.refusal("Reviewed set"));
        }
    }
    let envelope = json!({"revision": revision, "retrace_tracks": report});
    Ok(PreparedRetrace { candidate: candidate.map(Arc::unwrap_or_clone), report: envelope })
}

impl Session {
    /// `pcb.retrace_tracks`: retrace the selected straight segments to their effective
    /// preferred width at fixed centerlines, optionally widen them in steps, and publish the
    /// result as one undo step through the shared copper preparation job (or only report it on
    /// `dry_run`).
    pub(crate) fn retrace_tracks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.retrace_tracks_within(params, RETRACE_REPORT_MAX_BYTES)
    }

    /// [`Self::retrace_tracks`] with an explicit report byte budget.
    pub(crate) fn retrace_tracks_within(&mut self, params: &Value, report_budget: usize) -> Result<Value, CommandError> {
        let mut job = self.prepare_retrace_tracks_within(params, report_budget)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Retrace preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Retrace preparation returned no report.".into()))
    }
}
