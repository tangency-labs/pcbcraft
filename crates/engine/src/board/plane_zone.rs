//! Reviewed creation of an ordinary or Board-Outline-tied plane zone.
//! Neither preview nor apply calculates fill or adds another geometry or ownership record.
use super::{
    fill::FillObservation,
    reference_intent::{ReferenceBinding, ReferenceBindingState},
    view::{BoardTarget, BoardView},
    zones::{self, MAX_OUTLINE_PULLBACK_NM, Options, OutlineTie, Zone, ZoneDraft},
};
use crate::{CommandError, Project, Session, schematic::Point};
use pcbcraft_geometry::planar::{Edge, Regions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

/// Review a whole-board zone from an active plane default on a zone-free layer, or an exact match.
pub const PREVIEW_PLANE_ZONE: &str = "pcb.preview_plane_zone";
/// Create the exact reviewed zone on a zone-free layer, or return an exact match without editing it.
pub const APPLY_PLANE_ZONE: &str = "pcb.apply_plane_zone";

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// The proposed authored outline, not a prediction of the eventual filled copper.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZonePlan {
    pub layer: Uuid,
    pub net: Uuid,
    /// Integer-nanometre polygon of the proposed plane outline. Fill still clips copper to the
    /// actual board, cutouts and edge clearance.
    pub points: Vec<Point>,
    pub options: Options,
    /// Inward pullback from the Board Outline in integer nanometres (0 when full-board).
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub pullback_nm: i64,
    /// When true, the created zone stays tied to the Board Outline and regenerates on outline edits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tied_to_outline: bool,
    /// The existing UUID when these exact authored settings, tie state and outline already exist.
    pub existing_zone: Option<Uuid>,
}

/// Complete review and deterministic digest bound to the addressed opening and revision.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZoneReview {
    pub project: Uuid,
    pub opening: u64,
    pub board: Uuid,
    pub expected_revision: u64,
    pub plan: PlaneZonePlan,
    /// Use with the same arguments in Apply. A review digest is not an authorization token.
    pub acceptance: String,
}

/// The generated or matched zone's current fill state, independent of authored creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneZoneFillState {
    /// No fill for the current board is completed; this command does not schedule a pour.
    Pending,
    /// Existing explicit Remove pours suppression is still in effect.
    Unfilled,
    /// A calculation for this zone is current; it may have retained no islands.
    Ready,
    /// The current fill failed or contains no calculation for this zone.
    Unavailable,
}

/// Apply returns the native zone UUID and whether it was newly authored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZoneChange {
    pub revision: u64,
    pub zone: Uuid,
    pub created: bool,
    pub fill_state: PlaneZoneFillState,
}

impl PlaneZonePlan {
    /// Resolve one layer's explicit active default and valid stock. A new whole-board zone needs
    /// an empty layer and the ordinary zone edit's geometry support. An exact existing match
    /// changes nothing and also works beside teardrops, but unresolved same-layer nets
    /// must be reviewed before that match can be confirmed.
    fn on_board(
        view: BoardView<'_>,
        layer: Uuid,
        net: Option<Uuid>,
        options: Options,
        pullback_nm: i64,
        tied_to_outline: bool,
    ) -> Result<Self, CommandError> {
        if !view.setup().is_some_and(|setup| setup.copper_stack().any(|copper| copper.layer == layer)) {
            return Err(CommandError::InvalidParams("Choose a copper layer on this board.".into()));
        }
        OutlineTie { pullback_nm }.validate().map_err(CommandError::InvalidParams)?;
        let net = match net {
            // An explicit net is a fresh selection: it must be an active registered net, and a
            // split or retired record can never be chosen.
            Some(net) => match view.zone_net_state(net) {
                "active" => net,
                state => return Err(CommandError::InvalidParams(format!("Net {net} is {state}. Choose an active net."))),
            },
            // The saved default is a prefill; it must already be reviewed and ready.
            None => {
                let net = view.reference_intent().plane_default(layer).ok_or_else(|| {
                    CommandError::InvalidParams("Name a plane net for this layer, or assign a plane default in Board Setup.".into())
                })?;
                match view.reference_binding_state(ReferenceBinding::PlaneDefault { layer }) {
                    Some(ReferenceBindingState::Ready) => net,
                    Some(ReferenceBindingState::Split) => {
                        return Err(CommandError::InvalidParams(format!(
                            "Plane default net {net} split. Reaffirm the current net or choose a different active net in Board Setup."
                        )));
                    }
                    state => {
                        let state = state.map_or("missing", ReferenceBindingState::as_str);
                        return Err(CommandError::InvalidParams(format!("Plane default net {net} is {state}. Choose an active net in Board Setup.")));
                    }
                }
            }
        };
        options.validate().map_err(CommandError::InvalidParams)?;
        let points = if tied_to_outline || pullback_nm > 0 {
            outline_polygon_for_pullback(view, pullback_nm).map_err(CommandError::InvalidParams)?
        } else {
            let [left, top, right, bottom] = view.closed_stock_bounds().map_err(CommandError::InvalidParams)?;
            let rect = vec![
                Point { x_nm: left, y_nm: top },
                Point { x_nm: right, y_nm: top },
                Point { x_nm: right, y_nm: bottom },
                Point { x_nm: left, y_nm: bottom },
            ];
            zones::validate_outline(&rect).map_err(CommandError::InvalidParams)?;
            rect
        };
        let expected_tie = tied_to_outline.then_some(OutlineTie { pullback_nm });
        let point_count = points.len();
        let plan = Self { layer, net, points, options, pullback_nm, tied_to_outline, existing_zone: None };
        let on_layer = view.zones().iter().filter(|zone| zone.layers.contains(&layer));
        let coincident = on_layer.clone().filter(|zone| plan.same_envelope(zone));
        let exact = coincident.clone().filter(|zone| zone.options == plan.options && zone.outline_tie == expected_tie).map(|zone| zone.id).min();
        if exact.is_none()
            && let Some(zone) = coincident.min_by_key(|zone| zone.id)
        {
            return Err(CommandError::InvalidParams(format!(
                "An ordinary zone ({}) already uses this full-board outline and net with different settings. Edit it in Properties instead.",
                zone.id
            )));
        }
        // Retained fill cannot authorize overwriting an authored region: same-net zones may
        // connect pads differently, and another net's islands may be removed before this pours.
        let mut blockers: Vec<_> = on_layer.map(|zone| (zone, view.zone_net_state(zone.net))).collect();
        if let Some(id) = exact
            && blockers.iter().all(|&(_, state)| state == "active")
        {
            return Ok(Self { existing_zone: Some(id), ..plan });
        }
        if !blockers.is_empty() {
            blockers.sort_unstable_by_key(|(zone, _)| zone.id);
            let ids = blockers
                .iter()
                .map(|&(zone, state)| if state == "active" { zone.id.to_string() } else { format!("{} (net {} is {state})", zone.id, zone.net) })
                .collect::<Vec<_>>()
                .join(", ");
            let properties = if blockers.iter().any(|&(_, state)| state != "active") { " Review unresolved zone nets in Properties." } else { "" };
            return Err(CommandError::InvalidParams(format!(
                "Cannot generate a full-board zone on a layer that already has copper zones. In Layout, use Place → Zone to draw the intended regions, or edit ordinary zones with explicit boundaries or holes.{properties} Existing zones: {ids}."
            )));
        }
        if !view.teardrops().is_empty() {
            return Err(CommandError::Unavailable(super::teardrop::UNSUPPORTED.into()));
        }
        zones::validate_addition_capacity(view.zones(), point_count, 1).map_err(CommandError::InvalidParams)?;
        Ok(plan)
    }

    /// A simple polygon with the exact same cyclic vertex sequence (up to starting vertex and
    /// winding). Holes mean a distinct authored region, not a coincident envelope.
    fn same_envelope(&self, zone: &Zone) -> bool {
        zone.layers.contains(&self.layer) && zone.net == self.net && zone.holes.is_empty() && same_polygon(&zone.points, &self.points)
    }
}

/// Whether two simple closed polygons represent the same vertex cycle in either winding.
fn same_polygon(a: &[Point], b: &[Point]) -> bool {
    let n = a.len();
    if n != b.len() || n == 0 {
        return false;
    }
    let Some(start) = b.iter().position(|point| *point == a[0]) else {
        return false;
    };
    (0..n).all(|i| a[i] == b[(start + i) % n]) || (0..n).all(|i| a[i] == b[(start + n - i) % n])
}

/// Compute the straight-edged plane outline polygon inset from the board's sole closed straight
/// exterior contour by `pullback_nm`. Bounded to `zones::MAX_POINTS` exterior vertices.
pub(super) fn outline_polygon_for_pullback(view: BoardView<'_>, pullback_nm: i64) -> Result<Vec<Point>, String> {
    OutlineTie { pullback_nm }.validate()?;
    let exterior = view.closed_stock_exterior()?;
    inset_exterior_polygon(&exterior, pullback_nm)
}

const INSET_ROUNDING_NM: i64 = 2;

/// Offset kernels can round a vertex differently across builds. Only allow this on load,
/// and only for positive offsets: a zero pullback copies integer outline coordinates.
fn stored_inset_matches(stored: &[Point], expected: &[Point], pullback_nm: i64) -> bool {
    if pullback_nm == 0 {
        return same_polygon(stored, expected);
    }
    let n = stored.len();
    if n != expected.len() || n == 0 {
        return false;
    }
    let close = |a: Point, b: Point| {
        let dx = i128::from(a.x_nm) - i128::from(b.x_nm);
        let dy = i128::from(a.y_nm) - i128::from(b.y_nm);
        dx * dx + dy * dy <= i128::from(INSET_ROUNDING_NM).pow(2)
    };
    // Nearby vertices can both match the first point, so try each possible alignment.
    (0..n).any(|start| {
        let forward = (0..n).all(|i| close(stored[i], expected[(start + i) % n]));
        forward || (0..n).all(|i| close(stored[i], expected[(start + n - i) % n]))
    })
}

/// Check stored points against the complete native board, not against an intermediate edit or
/// during stepped per-zone validation. A tie must never silently change copper on reopen.
pub(crate) fn validate_stored_ties(project: &Project) -> Result<(), String> {
    let view = project.board_target().and_then(|target| project.board_view(target)).ok_or("Missing board for outline-tied zone.")?;
    let exterior = view.closed_stock_exterior()?;
    for zone in &project.board.zones {
        if let Some(tie) = zone.outline_tie {
            let expected = inset_exterior_polygon(&exterior, tie.pullback_nm)?;
            if !stored_inset_matches(&zone.points, &expected, tie.pullback_nm) {
                return Err(format!("Zone {} points do not match its outline_tie pullback from the Board Outline.", zone.id));
            }
        }
    }
    Ok(())
}

/// Synchronize every outline-tied zone on `next` whenever the Board Outline changed relative to
/// `previous`. Runs inside the same undoable transaction; any refusal rolls back the whole edit.
pub(crate) fn sync_tied_zones(previous: &Project, next: &mut Project) -> Result<(), CommandError> {
    if Arc::ptr_eq(&previous.board, &next.board) || !next.board.zones.iter().any(|zone| zone.outline_tie.is_some()) {
        return Ok(());
    }
    let maybe_outline_changed = previous.board.drawings != next.board.drawings
        || previous.board.outline != next.board.outline
        || previous.board.setup != next.board.setup
        || previous.board.footprints != next.board.footprints
        || previous.board.definitions != next.board.definitions;
    if !maybe_outline_changed {
        return Ok(());
    }
    let Some(target) = next.board_target() else {
        return Ok(());
    };
    let (Some(before_view), Some(after_view)) = (previous.board_view(target), next.board_view(target)) else {
        return Ok(());
    };
    if before_view.authored_outline() == after_view.authored_outline() && before_view.footprint_outline().eq(after_view.footprint_outline()) {
        return Ok(());
    }
    let exterior =
        after_view.closed_stock_exterior().map_err(|error| CommandError::InvalidParams(format!("Cannot update outline-tied plane zone: {error}")))?;
    let mut updated = Vec::new();
    for zone in &next.board.zones {
        if let Some(tie) = zone.outline_tie {
            let points = inset_exterior_polygon(&exterior, tie.pullback_nm)
                .map_err(|error| CommandError::InvalidParams(format!("Cannot update outline-tied zone {}: {error}", zone.id)))?;
            updated.push((zone.id, points));
        }
    }
    if !updated.is_empty() {
        let zones = &mut Arc::make_mut(&mut next.board).zones;
        for (id, points) in updated {
            if let Some(zone) = zones.iter_mut().find(|zone| zone.id == id) {
                zone.points = points;
            }
        }
        zones::validate(next).map_err(CommandError::InvalidParams)?;
    }
    Ok(())
}

/// Signed twice-area of a closed polygon (`> 0` when inward edge normals are `(-dy, dx)`).
fn signed_twice_area(points: &[Point]) -> i128 {
    let n = points.len();
    let mut area = 0i128;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        area += i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm);
    }
    area
}

/// Remove consecutive duplicate and collinear straight-through vertices from a closed ring.
fn simplify_closed_ring(points: &[Point]) -> Vec<Point> {
    let mut dedup = Vec::with_capacity(points.len());
    for &point in points {
        if dedup.last() != Some(&point) {
            dedup.push(point);
        }
    }
    while dedup.len() > 1 && dedup.first() == dedup.last() {
        dedup.pop();
    }
    let mut out = dedup;
    loop {
        let n = out.len();
        if n < 3 {
            break;
        }
        let mut next = Vec::with_capacity(n);
        for i in 0..n {
            let prev = out[(i + n - 1) % n];
            let curr = out[i];
            let after = out[(i + 1) % n];
            let v1x = i128::from(curr.x_nm) - i128::from(prev.x_nm);
            let v1y = i128::from(curr.y_nm) - i128::from(prev.y_nm);
            let v2x = i128::from(after.x_nm) - i128::from(curr.x_nm);
            let v2y = i128::from(after.y_nm) - i128::from(curr.y_nm);
            let cross = v1x * v2y - v1y * v2x;
            let dot = v1x * v2x + v1y * v2y;
            if cross == 0 && dot > 0 {
                continue;
            }
            next.push(curr);
        }
        if next.len() == n {
            break;
        }
        out = next;
    }
    out
}

/// Exact orientation of three integer points.
fn orient(a: Point, b: Point, c: Point) -> i128 {
    (i128::from(b.x_nm) - i128::from(a.x_nm)) * (i128::from(c.y_nm) - i128::from(a.y_nm))
        - (i128::from(b.y_nm) - i128::from(a.y_nm)) * (i128::from(c.x_nm) - i128::from(a.x_nm))
}

/// Whether `p` lies in the closed bounding box of segment `(a, b)`.
fn in_segment_box(p: Point, a: Point, b: Point) -> bool {
    (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
}

/// Whether two closed segments cross, overlap or touch.
fn segments_meet(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (ac, ad, ca, cb) = (orient(a, b, c), orient(a, b, d), orient(c, d, a), orient(c, d, b));
    (ac == 0 && in_segment_box(c, a, b))
        || (ad == 0 && in_segment_box(d, a, b))
        || (ca == 0 && in_segment_box(a, c, d))
        || (cb == 0 && in_segment_box(b, c, d))
        || (ac.signum() != ad.signum() && ca.signum() != cb.signum())
}

/// Whether `at` lies strictly inside simple polygon `ring` (not on any edge or vertex).
fn strictly_inside(ring: &[Point], at: Point) -> bool {
    let mut inside = false;
    for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        let side = orient(a, b, at);
        if side == 0 && in_segment_box(at, a, b) {
            return false;
        }
        if (a.y_nm > at.y_nm) != (b.y_nm > at.y_nm) && ((b.y_nm > a.y_nm && side > 0) || (b.y_nm < a.y_nm && side < 0)) {
            inside = !inside;
        }
    }
    inside
}

/// Squared Euclidean distance from point `p` to closed segment `(a, b)` in nm².
fn point_segment_dist_sq(p: Point, a: Point, b: Point) -> f64 {
    let abx = (b.x_nm - a.x_nm) as f64;
    let aby = (b.y_nm - a.y_nm) as f64;
    let apx = (p.x_nm - a.x_nm) as f64;
    let apy = (p.y_nm - a.y_nm) as f64;
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq == 0.0 { 0.0 } else { ((apx * abx + apy * aby) / len_sq).clamp(0.0, 1.0) };
    let dx = apx - t * abx;
    let dy = apy - t * aby;
    dx * dx + dy * dy
}

/// Squared distance between two non-intersecting closed segments in nm².
fn disjoint_segment_dist_sq(a: Point, b: Point, c: Point, d: Point) -> f64 {
    point_segment_dist_sq(a, c, d).min(point_segment_dist_sq(b, c, d)).min(point_segment_dist_sq(c, a, b)).min(point_segment_dist_sq(d, a, b))
}

/// Direct straight-edge miter inset for a positively oriented simple polygon. Returns `Some`
/// only when every edge preserves direction, stays strictly inside the exterior, does not touch
/// or cross itself or the exterior, and respects the pullback distance across every edge pair
/// with a 2 nm allowance for vertex rounding.
fn try_direct_miter_inset(exterior: &[Point], pullback_nm: i64) -> Option<Vec<Point>> {
    let n = exterior.len();
    if !(3..=zones::MAX_POINTS).contains(&n) {
        return None;
    }
    let d = pullback_nm as f64;
    let mut normals = Vec::with_capacity(n);
    for i in 0..n {
        let a = exterior[i];
        let b = exterior[(i + 1) % n];
        let dx = (b.x_nm - a.x_nm) as f64;
        let dy = (b.y_nm - a.y_nm) as f64;
        // Board coordinates are bounded; use correctly rounded sqrt rather than platform hypot.
        let len = (dx * dx + dy * dy).sqrt();
        if !len.is_finite() || len <= 0.0 {
            return None;
        }
        normals.push((-dy / len, dx / len));
    }
    let mut candidate = Vec::with_capacity(n);
    for i in 0..n {
        let prev_i = (i + n - 1) % n;
        let p_prev = exterior[prev_i];
        let p = exterior[i];
        let p_next = exterior[(i + 1) % n];
        let dx1 = i128::from(p.x_nm) - i128::from(p_prev.x_nm);
        let dy1 = i128::from(p.y_nm) - i128::from(p_prev.y_nm);
        let dx2 = i128::from(p_next.x_nm) - i128::from(p.x_nm);
        let dy2 = i128::from(p_next.y_nm) - i128::from(p.y_nm);
        let pull = i128::from(pullback_nm);
        // Keep axis-aligned orthogonal corners exact in integer nanometres.
        let (qx, qy) = if dy1 == 0 && dx2 == 0 {
            let ny1 = if dx1 > 0 { pull } else { -pull };
            let nx2 = if dy2 > 0 { -pull } else { pull };
            (i128::from(p.x_nm) + nx2, i128::from(p.y_nm) + ny1)
        } else if dx1 == 0 && dy2 == 0 {
            let nx1 = if dy1 > 0 { -pull } else { pull };
            let ny2 = if dx2 > 0 { pull } else { -pull };
            (i128::from(p.x_nm) + nx1, i128::from(p.y_nm) + ny2)
        } else {
            let (n1x, n1y) = normals[prev_i];
            let (n2x, n2y) = normals[i];
            let det = n1x * n2y - n1y * n2x;
            if !det.is_finite() || det.abs() < 1e-9 {
                return None;
            }
            let ux = d * (n2y - n1y) / det;
            let uy = d * (n1x - n2x) / det;
            if !ux.is_finite() || !uy.is_finite() {
                return None;
            }
            let ox = ux.round();
            let oy = uy.round();
            if ox.abs() > 2.0 * crate::schematic::MAX_CENTER_NM as f64 || oy.abs() > 2.0 * crate::schematic::MAX_CENTER_NM as f64 {
                return None;
            }
            (i128::from(p.x_nm) + ox as i128, i128::from(p.y_nm) + oy as i128)
        };
        let limit = i128::from(crate::schematic::MAX_CENTER_NM);
        if !(-limit..=limit).contains(&qx) || !(-limit..=limit).contains(&qy) {
            return None;
        }
        let q = Point { x_nm: qx as i64, y_nm: qy as i64 };
        if !crate::wire::valid_point(&q) {
            return None;
        }
        candidate.push(q);
    }
    for i in 0..n {
        let next = (i + 1) % n;
        let ox = i128::from(exterior[next].x_nm) - i128::from(exterior[i].x_nm);
        let oy = i128::from(exterior[next].y_nm) - i128::from(exterior[i].y_nm);
        let qx = i128::from(candidate[next].x_nm) - i128::from(candidate[i].x_nm);
        let qy = i128::from(candidate[next].y_nm) - i128::from(candidate[i].y_nm);
        if ox * qx + oy * qy <= 0 {
            return None;
        }
    }
    zones::validate_outline(&candidate).ok()?;
    if signed_twice_area(&candidate) <= 0 {
        return None;
    }
    if candidate.iter().any(|&q| !strictly_inside(exterior, q)) {
        return None;
    }
    let min_dist_nm = (pullback_nm - INSET_ROUNDING_NM).max(0) as f64;
    let min_dist_sq = min_dist_nm * min_dist_nm;
    for i in 0..n {
        let (qa, qb) = (candidate[i], candidate[(i + 1) % n]);
        for j in 0..n {
            let (ea, eb) = (exterior[j], exterior[(j + 1) % n]);
            if segments_meet(qa, qb, ea, eb) {
                return None;
            }
            if disjoint_segment_dist_sq(qa, qb, ea, eb) < min_dist_sq {
                return None;
            }
        }
    }
    Some(candidate)
}

/// Inset one validated closed exterior polygon inward by `pullback_nm`. Uses exact straight-edge
/// miter inset when valid, and falls back to the planar offset kernel when short edges collapse.
pub(super) fn inset_exterior_polygon(exterior: &[Point], pullback_nm: i64) -> Result<Vec<Point>, String> {
    OutlineTie { pullback_nm }.validate()?;
    let mut ring = simplify_closed_ring(exterior);
    if ring.len() < 3 {
        return Err("Draw a closed Board Outline before generating a full-board zone.".into());
    }
    if ring.len() > zones::MAX_POINTS {
        return Err(format!("The Board Outline exceeds the {}-vertex zone limit. Draw an ordinary zone instead.", zones::MAX_POINTS));
    }
    let area = signed_twice_area(&ring);
    if area == 0 {
        return Err("The Board Outline encloses zero area.".into());
    }
    if area < 0 {
        ring.reverse();
    }
    if pullback_nm == 0 {
        zones::validate_outline(&ring)?;
        return Ok(ring);
    }
    if let Some(miter) = try_direct_miter_inset(&ring, pullback_nm) {
        return Ok(miter);
    }
    let raw: Vec<[i64; 2]> = ring.iter().map(|p| [p.x_nm, p.y_nm]).collect();
    let region = Regions::polygon(&raw).map_err(|error| format!("Invalid Board Outline: {error}"))?;
    let eroded = region
        .offset_line_arc(-pullback_nm)
        .map_err(|_| "Pullback collapses or invalidates the Board Outline; choose a smaller pullback.".to_owned())?;
    if eroded.is_empty() {
        return Err("Pullback collapses the Board Outline; choose a smaller pullback.".into());
    }
    let boundaries = eroded.boundaries().map_err(|error| format!("Could not read pulled-back outline: {error}"))?;
    let [boundary] = boundaries.as_slice() else {
        return Err("Pullback splits the Board Outline into separate regions; choose a smaller pullback or draw ordinary zones.".into());
    };
    if !boundary.holes.is_empty() {
        return Err("Pullback produces an outline with interior voids; choose a smaller pullback or draw an ordinary zone.".into());
    }
    let mut points = Vec::with_capacity(boundary.outer.len());
    for edge in &boundary.outer {
        match *edge {
            Edge::Line { start_nm } => {
                let x = start_nm[0].round();
                let y = start_nm[1].round();
                if !x.is_finite() || !y.is_finite() {
                    return Err("Pullback produced non-finite outline coordinates.".into());
                }
                points.push(Point { x_nm: x as i64, y_nm: y as i64 });
            }
            Edge::Arc { .. } => {
                return Err("Pullback creates curved corners on this Board Outline; choose a smaller pullback or draw an ordinary zone.".into());
            }
        }
    }
    let mut points = simplify_closed_ring(&points);
    if signed_twice_area(&points) < 0 {
        points.reverse();
    }
    if points.len() > zones::MAX_POINTS {
        return Err(format!("The pulled-back Board Outline exceeds the {}-vertex zone limit. Draw an ordinary zone instead.", zones::MAX_POINTS));
    }
    zones::validate_outline(&points)?;
    Ok(points)
}

impl Session {
    /// Resolve a fresh, complete review from the same authored snapshot used for Apply. The
    /// digest covers the opening, project/board, expected revision and canonical plan including
    /// resolved options. Preview changes neither history nor derived fill authority.
    fn plane_zone_review(&self, params: &Value) -> Result<PlaneZoneReview, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        // Resolve by UUID value, not spelling: an equivalent uppercase form names the same board.
        let board = params["board"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .ok_or_else(|| CommandError::InvalidParams("Name the physical board to address by UUID.".into()))?;
        let target = project.resolve_board(Some(&board.to_string()))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let layer =
            serde_json::from_value(params["layer"].clone()).map_err(|error| CommandError::InvalidParams(format!("Invalid layer: {error}")))?;
        let net = params
            .get("net")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(format!("Invalid net: {error}")))?;
        let options = params
            .get("options")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(format!("Invalid zone options: {error}")))?
            .unwrap_or_else(Options::new_zone);
        let pullback_nm = match params.get("pullback_nm") {
            None => 0,
            Some(value) => value
                .as_i64()
                .filter(|n| (0..=MAX_OUTLINE_PULLBACK_NM).contains(n))
                .ok_or_else(|| CommandError::InvalidParams(format!("Outline pullback must be from 0 to {MAX_OUTLINE_PULLBACK_NM} nm.")))?,
        };
        let tied_to_outline = match params.get("tie_to_outline") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| CommandError::InvalidParams("Invalid tie_to_outline flag.".into()))?,
        };
        let plan = PlaneZonePlan::on_board(view, layer, net, options, pullback_nm, tied_to_outline)?;
        // An existing zone that already matches is a no-op even when its imported lines are
        // narrower than the board allows; only a new zone must meet the minimum.
        if plan.existing_zone.is_none() {
            super::zones::require_hatch_width(project, Some(&board.to_string()), plan.options.hatch)?;
        }
        let opening = self.history_root_revision();
        let expected_revision = self.revision();
        let bytes =
            serde_json::to_vec(&(target, opening, expected_revision, &plan)).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let mut digest = Sha256::new();
        digest.update(b"pcbcraft:plane-zone-review:1\0");
        // Numeric revisions can coincide in independently opened sessions.
        let salt = match self.plane_review_identity.get() {
            Some(existing) => existing,
            None => {
                let proposal_salt = crate::fresh_id()?;
                self.plane_review_identity.get_or_init(|| proposal_salt)
            }
        };
        digest.update(salt.as_bytes());
        digest.update(bytes);
        Ok(PlaneZoneReview {
            project: target.project,
            opening,
            board: target.board,
            expected_revision,
            plan,
            acceptance: format!("{:x}", digest.finalize()),
        })
    }

    /// Preview only an admissible zone; a conflicting or invalid request has nothing to accept.
    pub(crate) fn preview_plane_zone(&self, params: &Value) -> Result<Value, CommandError> {
        Ok(json!(self.plane_zone_review(params)?))
    }

    /// Recompute and check the review, then commit through the ordinary zone transaction. Every
    /// refusal precedes publication. A duplicate is a no-op, and fill inspection neither pours
    /// copper nor lifts explicit Remove pours suppression.
    pub(crate) fn apply_plane_zone(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let mismatch =
            || CommandError::InvalidParams("The full-board zone preview changed or was not accepted. Preview again before applying.".into());
        let acceptance = params["acceptance"].as_str().filter(|token| token.len() == 64).ok_or_else(mismatch)?;
        let review = self.plane_zone_review(params)?;
        if acceptance != review.acceptance {
            return Err(mismatch());
        }
        let plan = review.plan;
        let created = plan.existing_zone.is_none();
        let zone = match plan.existing_zone {
            Some(id) => id,
            None => self.add_zone_to_candidate(
                self.open_project()?.clone(),
                ZoneDraft {
                    layers: vec![plan.layer],
                    net: plan.net,
                    points: plan.points,
                    holes: Vec::new(),
                    options: plan.options,
                    outline_tie: plan.tied_to_outline.then_some(OutlineTie { pullback_nm: plan.pullback_nm }),
                },
            )?,
        };
        let target = BoardTarget { project: review.project, board: review.board };
        let fill_state = self.project().and_then(|project| project.board_view(target)).map_or(PlaneZoneFillState::Unavailable, |view| {
            let (_, observation) = view.observe_zone_fill();
            match observation {
                FillObservation::Suppressed => PlaneZoneFillState::Unfilled,
                FillObservation::Pending => PlaneZoneFillState::Pending,
                FillObservation::Ready { fill, .. } if fill.zones.iter().any(|filled| filled.id == zone) => PlaneZoneFillState::Ready,
                _ => PlaneZoneFillState::Unavailable,
            }
        });
        Ok(json!(PlaneZoneChange { revision: self.revision(), zone, created, fill_state }))
    }
}

#[cfg(test)]
mod tests;
