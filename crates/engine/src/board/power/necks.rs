//! Current-neck report: routed copper narrower than the width each net's authored current needs.
//!
//! Every active registry net whose own or class intent authors a maximum continuous current
//! and an allowed temperature rise gets a required width per copper layer from the inverted
//! IPC-2221A relationship ([`width_estimate`]), selected through the same single-owner rule as
//! the `min_track_width_nm` resolution. The board's routed straight and arc tracks are walked
//! once through [`BoardView::routed_segments`]; a segment of a scanned net narrower than its
//! layer's requirement is a `current_neck` finding, a pad on the same copper island whose land
//! is narrower than the requirement on a layer that island is routed on is a `pad_entry`
//! finding, and a filled pour island of the net with a throat narrower than the requirement on
//! its layer is a `pour_neck` finding. Parallel vias are sized together at each layer change.
//!
//! Unknowns stay unknown: a split net, conflicting class targets, incomplete intent, a missing
//! board counterpart, unavailable zone fill and a layer without usable copper thickness are
//! statuses, never passes. The result is an estimate that does not establish ampacity.

use super::{IPC2221_K_INNER, IPC2221_K_OUTER, MAX_LISTED, SegmentShape, StackFacts, resolve_net_membership_using, width_estimate};
use crate::{
    CommandError, Session,
    board::{
        definition::PadShape,
        track::NetGap,
        view::{NetCounterpart, PadLand},
    },
    nets::{ClassTarget, State},
    schematic::Point,
};
use pcbcraft_geometry::planar::{Edge, Operation, Regions};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

mod vias;

/// Report undersized routed copper and via groups for nets with authored current.
pub const CURRENT_NECKS: &str = "pcb.analyze_current_necks";

/// Version of the current-neck report contract, raised when the report shape changes.
pub(crate) const NECK_REPORT_VERSION: u8 = 2;

/// Maximum binary-search iterations when narrowing down a pour throat's actual width.
/// 32 halvings cover any valid board width down to 1 nm.
const POUR_WIDTH_SEARCH_STEPS: usize = 32;

/// Why a net with current intent was not compared against its copper.
const SHARED_COPPER: &str = "Another net with current intent resolves to the same board copper; review the board update before sizing it.";

/// One net with authored current intent and what its copper showed.
struct NetRow {
    net: Uuid,
    name: Option<String>,
    /// The owner of the intent: `{"net": id}` or `{"net_classes": [ids]}`.
    source: Value,
    current: Option<String>,
    rise: Option<String>,
    /// Set when the net's copper was not compared, with the reason a reviewer reads.
    blocked: Option<(&'static str, Option<String>)>,
    membership: Option<usize>,
    /// Required width per copper layer, with the estimate's report.
    layers: BTreeMap<Uuid, (Option<i64>, Value)>,
    segments_checked: usize,
    /// Contact groups with tracks or arcs but no unique owner, counted separately from segments.
    route_conflicts: usize,
    routes_unresolved: usize,
    /// Segments on a layer without a usable requirement, with the first such layer's status.
    segments_unknown: usize,
    unknown_status: Option<String>,
    necks: usize,
    pads_checked: usize,
    pads_unchecked: usize,
    pad_entries: usize,
    zones_checked: usize,
    zones_unchecked: usize,
    zones_unknown: usize,
    pour_necks: usize,
    vias: vias::Summary,
}

impl NetRow {
    /// The single status of the row. Findings outrank unknowns because they are actionable,
    /// and the unknown/unchecked counts stay in the row, so a net is `ok` only when every
    /// supported copper element was compared and none was undersized.
    fn status(&self) -> String {
        if let Some((status, _)) = self.blocked {
            status.to_owned()
        } else if self.necks + self.pad_entries + self.pour_necks + self.vias.shortfalls > 0 {
            "necks".to_owned()
        } else if self.route_conflicts + self.routes_unresolved > 0 {
            "routes_unchecked".to_owned()
        } else if let Some(status) = &self.unknown_status {
            status.clone()
        } else if self.zones_unchecked > 0 {
            "zones_unchecked".to_owned()
        } else if self.pads_unchecked > 0 {
            "pads_unchecked".to_owned()
        } else if self.vias.unchecked.is_some() {
            "vias_unchecked".to_owned()
        } else if self.segments_checked == 0 && self.zones_checked == 0 && self.vias.checked == 0 {
            "unrouted".to_owned()
        } else {
            "ok".to_owned()
        }
    }

    /// Directly owned zones do not require a track or pad membership.
    fn scanned(&self) -> bool {
        self.blocked.is_none()
    }

    fn to_json(&self, facts: &StackFacts, stack: &[Uuid]) -> Value {
        let layers: Vec<Value> = stack
            .iter()
            .filter_map(|layer| self.layers.get(layer).map(|estimate| (layer, estimate)))
            .map(|(layer, (width, report))| {
                json!({
                    "layer": layer,
                    "layer_class": facts.class(*layer).as_str(),
                    "required_width_nm": width,
                    "status": report["status"],
                    "thickness_nm": report["thickness_nm"],
                    "thickness_basis": report["thickness_basis"],
                    "thickness_source": report["thickness_source"],
                })
            })
            .collect();
        json!({
            "net": self.net,
            "name": self.name,
            "source": self.source,
            "status": self.status(),
            "reason": self.blocked.as_ref().and_then(|(_, reason)| reason.clone()),
            "current": self.current.as_ref().map(|value| json!({"value": value, "unit": "A", "provenance": "authored"})),
            "temperature_rise": self.rise.as_ref().map(|value| json!({"value": value, "unit": "K", "provenance": "authored"})),
            "layers": layers,
            "segments_checked": self.segments_checked,
            "route_conflicts": self.route_conflicts,
            "routes_unresolved": self.routes_unresolved,
            "segments_unknown": self.segments_unknown,
            "necks": self.necks,
            "pads_checked": self.pads_checked,
            "pads_unchecked": self.pads_unchecked,
            "pad_entries": self.pad_entries,
            "zones_checked": self.zones_checked,
            "zones_unchecked": self.zones_unchecked,
            "zones_unknown": self.zones_unknown,
            "pour_necks": self.pour_necks,
            "via_transitions_checked": self.vias.checked,
            "via_shortfalls": self.vias.shortfalls,
            "vias_unchecked_reason": self.vias.unchecked,
        })
    }
}

/// A segment is a neck only when strictly narrower: an exact match passes, matching the
/// clearance and capacity conventions.
fn is_neck(width_nm: i64, required_nm: i64) -> bool {
    width_nm < required_nm
}

/// Erode a planar region inward by `radius`, preferring line/arc offsets and falling back to
/// general offsets for free-form curves.
fn erode(region: &Regions, radius: i64) -> Result<Regions, String> {
    if radius <= 0 {
        return Ok(region.clone());
    }
    region.offset_line_arc(-radius).or_else(|_| region.offset(-radius)).map_err(|error| error.to_string())
}

/// A point on the surviving core or disappearing bridge, checked after rounding against
/// the original copper. The envelope's center can be in a hole or outside a bent strip.
fn material_point(part: &Regions, core: &Regions) -> Option<Point> {
    let [x0, y0, x1, y1] = core.bounds_nm()?;
    let center = [x0.midpoint(x1).round() as i64, y0.midpoint(y1).round() as i64];
    let on_copper = |[x_nm, y_nm]: [i64; 2]| (part.contains([x_nm, y_nm]).ok()? == Some(true)).then_some(Point { x_nm, y_nm });
    if core.contains(center).ok()? == Some(true) {
        return on_copper(center);
    }
    // The core boundary is already inset from the original edge by the measured radius.
    let boundary = core.boundaries().ok()?.into_iter().next()?;
    let start_nm = match boundary.outer.first()? {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    };
    on_copper(start_nm.map(|v| v.round() as i64))
}

/// Locate a disappearing bridge strip between two distinct survivors of `first_split`.
/// Returns `None` if regrowing or differencing fails, if the pair count exceeds 256, or
/// if no disappearing strip connects two survivors on copper.
fn disappeared_bridge_point(part: &Regions, last_ok: &Regions, first_split: &Regions) -> Option<Point> {
    const GROW_NM: i64 = 101;
    let grown = first_split.offset_line_arc(GROW_NM).or_else(|_| first_split.offset(GROW_NM)).ok()?;
    let disappeared = last_ok.boolean(&grown, Operation::Difference).ok()?;
    if disappeared.region_count().saturating_mul(first_split.region_count()) > 256 {
        return None;
    }
    for strip in disappeared.islands() {
        let mut contacts = 0;
        for survivor in first_split.islands() {
            if strip.material_gap_nm(&survivor).ok()?? <= GROW_NM as f64 + 1.0 {
                contacts += 1;
                if contacts == 2 {
                    if let Some(point) = material_point(part, &strip) {
                        return Some(point);
                    }
                    break;
                }
            }
        }
    }
    None
}

/// Locate a sharp point-pinch split analytically from the closest boundary pair between
/// distinct survivors of `first_split`, without offsetting sharp cusps. Requires the
/// witness to lie strictly inside `part` and within 4 nm of `last_ok`.
fn pinch_midpoint(part: &Regions, last_ok: &Regions, first_split: &Regions) -> Option<Point> {
    let survivors: Vec<Regions> = first_split.islands().collect();
    if !(2..=16).contains(&survivors.len()) {
        return None;
    }
    let valid = |point: [i64; 2]| {
        let on_part = part.contains(point).ok()? == Some(true);
        let near_ok = last_ok.signed_point_margin_nm([point[0] as f64, point[1] as f64]).ok()?? <= 4.0;
        (on_part && near_ok).then_some(Point { x_nm: point[0], y_nm: point[1] })
    };
    let touching_vertex = |a: &Regions, b: &Regions| {
        let boundaries = a.boundaries().ok()?;
        for edge in boundaries.iter().flat_map(|boundary| &boundary.outer).take(256) {
            let start = match *edge {
                Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
            };
            if b.signed_point_margin_nm(start).ok().flatten().is_some_and(|margin| margin <= 1.0)
                && let Some(point) = valid(start.map(|v| v.round() as i64))
            {
                return Some(point);
            }
        }
        None
    };
    let mut pairs = Vec::new();
    for (i, left) in survivors.iter().enumerate() {
        for right in &survivors[i + 1..] {
            match left.nearest_boundary_points_nm(right) {
                Ok(Some([p, q])) => pairs.push(((q[0] - p[0]).hypot(q[1] - p[1]), p, q)),
                Ok(None) if left.material_gap_nm(right).ok().flatten() == Some(0.0) => {
                    if let Some(point) = touching_vertex(left, right).or_else(|| touching_vertex(right, left)) {
                        return Some(point);
                    }
                }
                _ => {}
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, p, q) in pairs {
        if let Some(point) = valid([p[0].midpoint(q[0]).round() as i64, p[1].midpoint(q[1]).round() as i64]) {
            return Some(point);
        }
    }
    None
}

/// A collapsing core itself locates the measurement. For a split, first try locating a
/// disappearing bridge strip between two distinct survivors, then fall back to an analytic
/// closest-survivor midpoint when a sharp point-pinch splits without a usable strip.
fn throat_location(part: &Regions, last_ok: &Regions, first_split: &Regions) -> Option<Point> {
    if first_split.is_empty() {
        return material_point(part, last_ok);
    }
    disappeared_bridge_point(part, last_ok, first_split).or_else(|| pinch_midpoint(part, last_ok, first_split))
}

/// A concentric ring collapses along an entire circle. Measure that circle directly,
/// avoiding a degenerate offset with coincident inner and outer loops.
fn annulus(part: &Regions) -> Option<(i64, Point)> {
    let boundaries = part.boundaries().ok()?;
    let [boundary] = boundaries.as_slice() else { return None };
    let [hole] = boundary.holes.as_slice() else { return None };
    let circle = |edges: &[Edge]| {
        let Edge::Arc { center_nm, radius_nm, .. } = *edges.first()? else { return None };
        let mut sweep = 0.0;
        for &edge in edges {
            let Edge::Arc { center_nm: c, radius_nm: r, sweep_rad, .. } = edge else { return None };
            if c != center_nm || r != radius_nm {
                return None;
            }
            sweep += sweep_rad;
        }
        ((sweep.abs() - std::f64::consts::TAU).abs() < 1e-9).then_some((center_nm, radius_nm))
    };
    let ([x, y], outer) = circle(&boundary.outer)?;
    let (center, inner) = circle(hole)?;
    if center != [x, y] {
        return None;
    }
    let point = Point { x_nm: (x + inner.midpoint(outer)).round() as i64, y_nm: y.round() as i64 };
    Some(((outer - inner).round() as i64, point))
}

/// Convert a resolved pad land to its planar copper region for pour-contact checks.
fn pad_region(land: &PadLand) -> Result<Regions, String> {
    if let Some(material) = land.analytic_material() {
        return Ok(material.clone());
    }
    land.contour().planar_region(|p| [p.x_nm, p.y_nm], 0).map_err(|e| e.to_string())
}

/// Whether `region` intersects `pad` using its cached bounding box as a fast reject.
fn contacts_pad(region: &Regions, pad: &Regions, pad_bounds: [f64; 4]) -> Result<bool, String> {
    if !region.may_intersect_box(pad_bounds).map_err(|e| e.to_string())? {
        return Ok(false);
    }
    Ok(!region.boolean(pad, Operation::Intersection).map_err(|e| e.to_string())?.is_empty())
}

/// Planar copper region and cached bounding box for one pad on a zone's layer.
type PadCopper = (Regions, [f64; 4]);

/// Contacting external pad together with its portion outside the pour island.
struct ExternalPad {
    pad: Regions,
    pad_bounds: [f64; 4],
    outside: Regions,
    outside_bounds: [f64; 4],
}

/// Return the first external pad whose outside portion vanished under erosion at `radius`
/// (unless the pad itself is wide enough to survive erosion and remains connected to `core`),
/// or `None` if every external pad still has surviving copper.
fn disconnected_pad(core: &Regions, pads: &[ExternalPad], radius: i64) -> Result<Option<usize>, String> {
    for (index, entry) in pads.iter().enumerate() {
        if !contacts_pad(core, &entry.outside, entry.outside_bounds)?
            && (erode(&entry.pad, radius)?.is_empty() || !contacts_pad(core, &entry.pad, entry.pad_bounds)?)
        {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

/// Whether pour copper at least about `2 * radius` wide reaches a pad that lies wholly inside
/// the pour. `core` is the pour eroded by `radius`, so every point within `radius` of it lies
/// under a disk of that radius that fits in the pour. The center of the pad's envelope must be
/// such a point: an edge or corner that only touches wide copper at the mouth of a narrow
/// finger is not enough. A pad that is not convex can surround its center without copper
/// there, so its own copper must also come within `radius` of the core.
fn wide_copper_reaches(core: &Regions, pad: &Regions, [x0, y0, x1, y1]: [f64; 4], radius: i64) -> Result<bool, String> {
    /// Allowance for the rounding of the eroded boundary and of the pad envelope.
    const ROUNDING_NM: f64 = 2.0;
    let reach = radius as f64 + ROUNDING_NM;
    let margin = core.signed_point_margin_nm([x0.midpoint(x1), y0.midpoint(y1)]).map_err(|e| e.to_string())?;
    if margin.is_none_or(|margin| margin > reach) {
        return Ok(false);
    }
    Ok(pad.is_convex() || core.material_gap_nm(pad).map_err(|e| e.to_string())?.is_some_and(|gap| gap <= reach))
}

/// Detect whether a filled pour island has a connecting throat, whole-island width, or
/// same-net pad connection (such as a thermal spoke or partial corner overlap) narrower
/// than `required_nm`.
///
/// Contacting same-net pads that extend outside the island are united with it before erosion
/// so the combined copper geometry checks actual transverse throats (catching narrow
/// thermal spokes and diagonal corner junctions without mistaking wide shallow overlaps for
/// narrow necks). If the outside part of a contacting pad, or the pour itself outside the
/// external pads, vanishes under erosion while other copper survives unsplit, the island
/// returns an error so callers count it as `zones_unchecked` rather than reporting `ok` or
/// fabricating a neck width.
///
/// Pads wholly inside the island do not alter its boundary, so the concentric-ring shortcut
/// still applies when no external pad contacts the island. A narrow finger that ends on such a
/// covered pad erodes away without a split, so when no neck is found, copper as wide as the
/// largest probe must still reach each covered pad ([`wide_copper_reaches`]); otherwise the
/// island returns an error and counts as unchecked.
///
/// Uses `check_radius = ((required_nm - 2) / 2).max(0)` so an exact odd-width pour retains
/// at least a 3 nm core and is never falsely flagged due to 1 nm kernel rounding (at the
/// cost that a pour 1 nm below an odd requirement can pass).
///
/// A split can be temporary: the smaller lobe can disappear before the requested erosion.
/// Probe opposing-boundary contacts in order, then `check_radius`. Only refine the first
/// detected split/collapse, never bisect across later lobe loss.
fn pour_neck(region: &Regions, required_nm: i64, same_net_pads: &[PadCopper]) -> Result<Option<(i64, Point)>, String> {
    let check_radius = ((required_nm - 2) / 2).max(0);
    if region.is_empty() {
        return Err("No filled material to measure".into());
    }
    if check_radius <= 0 {
        return Ok(None);
    }
    let mut narrowest: Option<(i64, Point)> = None;
    for part in region.islands() {
        let mut external_pads = Vec::new();
        let mut covered_pads = Vec::new();
        for (pad, bounds) in same_net_pads {
            if part.covers_box(*bounds).map_err(|e| e.to_string())? {
                covered_pads.push((pad, *bounds));
            } else if contacts_pad(&part, pad, *bounds)? {
                let outside = pad.boolean(&part, Operation::Difference).map_err(|e| e.to_string())?;
                if outside.is_empty() {
                    covered_pads.push((pad, *bounds));
                } else {
                    let outside_bounds = outside.bounds_nm().ok_or("Cannot compute bounds for external pad copper")?;
                    external_pads.push(ExternalPad { pad: pad.clone(), pad_bounds: *bounds, outside, outside_bounds });
                }
            }
        }
        if external_pads.is_empty()
            && let Some((width, point)) = annulus(&part)
        {
            if width <= 0 || part.contains([point.x_nm, point.y_nm]).map_err(|e| e.to_string())? != Some(true) {
                return Err("Cannot locate the annular pour centerline".into());
            }
            if is_neck(width, required_nm) && narrowest.is_none_or(|(best, _)| width < best) {
                narrowest = Some((width, point));
            }
            continue;
        }
        let (combined, pour_outside_pads) = if external_pads.is_empty() {
            (part, None)
        } else {
            let mut pad_regions = Vec::with_capacity(external_pads.len());
            pad_regions.extend(external_pads.iter().map(|entry| entry.pad.clone()));
            let pads_union = Regions::union_all(&pad_regions).map_err(|e| e.to_string())?;
            let pour_outside = part.boolean(&pads_union, Operation::Difference).map_err(|e| e.to_string())?;
            let pour_outside_pads = if pour_outside.is_empty() {
                None
            } else {
                let bounds = pour_outside.bounds_nm().ok_or("Cannot compute bounds for pour copper outside external pads")?;
                Some((pour_outside, bounds))
            };
            let mut inputs = Vec::with_capacity(1 + external_pads.len());
            inputs.push(part);
            inputs.extend(pad_regions);
            let united = Regions::union_all(&inputs).map_err(|e| e.to_string())?;
            if united.region_count() != 1 {
                return Err("Cannot combine pour island with contacting pads".into());
            }
            (united, pour_outside_pads)
        };
        let mut probes = BTreeSet::from([check_radius]);
        if !combined.is_convex() {
            for radius in combined.erosion_contact_radii_nm(check_radius - 1, 64).map_err(|e| e.to_string())? {
                // A zero-width contact can still be joined at kernel tolerance. Check just beyond it too.
                probes.extend([radius, radius + 1]);
            }
        }
        let mut lo = 0;
        let mut last_ok = combined.clone();
        let mut event = None;
        for radius in probes {
            let core = erode(&combined, radius)?;
            if core.region_count() != 1 {
                event = Some((radius, core));
                break;
            }
            if disconnected_pad(&core, &external_pads, radius)?.is_some() {
                return Err("External same-net pad vanished before splitting the pour".into());
            }
            if let Some((pour_outside, pour_bounds)) = &pour_outside_pads
                && !contacts_pad(&core, pour_outside, *pour_bounds)?
            {
                return Err("Pour island vanished beside external same-net pad without splitting".into());
            }
            lo = radius;
            last_ok = core;
        }
        let Some((mut hi, mut first_split)) = event else {
            // Every probe passed, so `last_ok` is the core at `check_radius`, the largest probe.
            for (pad, bounds) in covered_pads {
                if !wide_copper_reaches(&last_ok, pad, bounds, check_radius)? {
                    return Err("Narrow pour copper around a covered same-net pad vanished without splitting".into());
                }
            }
            continue;
        };
        for _ in 0..POUR_WIDTH_SEARCH_STEPS {
            if hi - lo <= 1 {
                break;
            }
            let mid = lo + (hi - lo) / 2;
            let eroded = erode(&combined, mid)?;
            if eroded.region_count() == 1 {
                if disconnected_pad(&eroded, &external_pads, mid)?.is_some() {
                    return Err("External same-net pad vanished before splitting the pour".into());
                }
                if let Some((pour_outside, pour_bounds)) = &pour_outside_pads
                    && !contacts_pad(&eroded, pour_outside, *pour_bounds)?
                {
                    return Err("Pour island vanished beside external same-net pad without splitting".into());
                }
                lo = mid;
                last_ok = eroded;
            } else {
                hi = mid;
                first_split = eroded;
            }
        }
        let actual_width_nm = (2 * hi).clamp(1, required_nm - 1);
        let location = throat_location(&combined, &last_ok, &first_split).ok_or("Cannot locate the pour bottleneck")?;
        if narrowest.is_none_or(|(best_width, _)| actual_width_nm < best_width) {
            narrowest = Some((actual_width_nm, location));
        }
    }
    Ok(narrowest)
}

impl Session {
    /// Compare every routed segment and entered pad of each net with authored current intent
    /// against the IPC-2221A width that intent requires, without changing revision, history or
    /// saved bytes. The result remains available when MCP suppresses ordinary project inspection.
    pub(crate) fn current_necks_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        view.require_pad_group_geometry_support().map_err(CommandError::Unavailable)?;
        // A fill job can publish while we scan. Use the same snapshot for connectivity and widths.
        let fill = view.completed_zone_fill().map(|(_, fill)| fill);
        let presentation = view.copper_presentation_from(fill.as_deref()).map_err(CommandError::Unavailable)?;
        let setup = view.setup();
        let facts = StackFacts::collect(setup);
        let stack: Vec<Uuid> = setup.map(|setup| setup.copper_stack().map(|layer| layer.layer).collect()).unwrap_or_default();
        let counterparts = view.net_counterparts();
        let zone_owners: BTreeSet<_> = view.zones().iter().map(|zone| zone.net).collect();

        // Collect requirements: one probe per net selects the owner, then the per-layer
        // estimate is shared by every net with the same inputs.
        let mut estimates: BTreeMap<(String, String, Uuid), (Option<i64>, Value)> = BTreeMap::new();
        let mut records: Vec<_> = project.net_registry.records.iter().filter(|record| matches!(record.state, State::Active {})).collect();
        records.sort_by_key(|record| record.id);
        let mut rows = Vec::new();
        let mut nets_without_intent = 0usize;
        for record in records {
            let classes: BTreeSet<Uuid> = record.class_bindings.iter().map(|binding| binding.class).collect();
            let Some((_, probe)) = project.width_target(record, &classes, setup, None) else {
                nets_without_intent += 1;
                continue;
            };
            let text = |key: &str| probe[key].as_str().map(str::to_owned);
            let mut row = NetRow {
                net: record.id,
                name: None,
                source: probe["source"].clone(),
                current: text("current_a"),
                rise: text("rise_k"),
                blocked: None,
                membership: None,
                layers: BTreeMap::new(),
                segments_checked: 0,
                route_conflicts: 0,
                routes_unresolved: 0,
                segments_unknown: 0,
                unknown_status: None,
                necks: 0,
                pads_checked: 0,
                pads_unchecked: 0,
                pad_entries: 0,
                zones_checked: 0,
                zones_unchecked: 0,
                zones_unknown: 0,
                pour_necks: 0,
                vias: vias::Summary::default(),
            };
            match probe["status"].as_str() {
                // Complete inputs: a requirement exists once a layer is chosen.
                Some("layer_required") => {}
                Some("needs_review") => row.blocked = Some(("needs_review", None)),
                Some("conflicting_classes") => row.blocked = Some(("conflicting_classes", None)),
                Some("incomplete_intent") => row.blocked = Some(("incomplete_intent", None)),
                // Any other probe outcome is not a usable requirement, never a pass.
                _ => row.blocked = Some(("needs_review", None)),
            }
            let target = ClassTarget::Persistent { project: project.id, scope: project.net_scope(), net: record.id };
            let mut counterpart = None;
            let resolved = resolve_net_membership_using(project, &target, |index| {
                let found = counterparts.schematic_to_board(index);
                counterpart = Some(found);
                found
            });
            match resolved {
                Ok((membership, _)) => {
                    row.membership = Some(membership);
                    row.name = view.net_membership_name(membership);
                }
                // A label-only net may own a zone by UUID. Do not bypass a pending update,
                // failed target validation or an existing intent review block.
                Err(_) if counterpart == Some(NetCounterpart::Unavailable) && zone_owners.contains(&record.id) => {}
                Err(error) if row.blocked.is_none() => {
                    let pending = counterpart == Some(NetCounterpart::PendingUpdate);
                    row.blocked = Some((if pending { "pending_update" } else { "no_board_counterpart" }, Some(error.to_string())));
                }
                Err(_) => {}
            }
            if row.blocked.is_none()
                && let (Some(current), Some(rise)) = (row.current.clone(), row.rise.clone())
            {
                for &layer in &stack {
                    let estimate =
                        estimates.entry((current.clone(), rise.clone(), layer)).or_insert_with(|| width_estimate(setup, layer, &current, &rise));
                    row.layers.insert(layer, estimate.clone());
                }
            }
            rows.push(row);
        }

        // Two nets with intent on one copper membership cannot be sized apart: neither is
        // compared, and both say why.
        let mut owners: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            if let (true, Some(membership)) = (row.scanned(), row.membership) {
                owners.entry(membership).or_default().push(index);
            }
        }
        let mut by_membership: BTreeMap<usize, usize> = BTreeMap::new();
        for (membership, indices) in owners {
            if let [only] = indices.as_slice() {
                by_membership.insert(membership, *only);
            } else {
                for index in indices {
                    rows[index].blocked = Some(("needs_review", Some(SHARED_COPPER.to_owned())));
                    rows[index].layers.clear();
                }
            }
        }

        // Ambiguous routes cannot be sized, but must not disappear from an otherwise clean net.
        for &(membership, gap) in &presentation.routed_gaps {
            let Some(&index) = by_membership.get(&membership) else { continue };
            match gap {
                NetGap::Conflict => rows[index].route_conflicts += 1,
                NetGap::Unresolved => rows[index].routes_unresolved += 1,
            }
        }

        // One walk over the board's routed segments in stored order via the shared power.rs walker.
        let mut findings = Vec::new();
        let mut island_layers: BTreeMap<usize, BTreeSet<Uuid>> = BTreeMap::new();
        for segment in view.routed_segments(&presentation) {
            let Some(&index) = by_membership.get(&segment.membership) else { continue };
            let row = &mut rows[index];
            row.segments_checked += 1;
            island_layers.entry(segment.island).or_default().insert(segment.layer);
            let Some(&(Some(required), _)) = row.layers.get(&segment.layer) else {
                row.segments_unknown += 1;
                if row.unknown_status.is_none() {
                    let status = row.layers.get(&segment.layer).and_then(|(_, report)| report["status"].as_str()).unwrap_or("unknown_thickness");
                    row.unknown_status = Some(status.to_owned());
                }
                continue;
            };
            if !is_neck(segment.width_nm, required) {
                continue;
            }
            row.necks += 1;
            let (kind, location) = match segment.shape {
                SegmentShape::Track => ("track", json!({"start": segment.start, "end": segment.end})),
                SegmentShape::Arc { center } => ("arc", json!({"start": segment.start, "end": segment.end, "center": center})),
            };
            findings.push(json!({
                "kind": "current_neck",
                "message": format!(
                    "Routed {kind} is {} nm wide; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate).",
                    segment.width_nm
                ),
                "items": [segment.id.to_string()],
                "detail": {
                    "net": row.net,
                    "layer": segment.layer,
                    "layer_class": facts.class(segment.layer).as_str(),
                    "segment": kind,
                    "actual_width_nm": segment.width_nm,
                    "required_width_nm": required,
                    "location": location,
                    "basis": "current_intent",
                    "source": row.source,
                },
            }));
        }

        // Pad entry: pads on an island the net is routed on, compared on the routed layers.
        for footprint in view.footprints() {
            for pad in &footprint.pads {
                // Legacy markers have logical membership but never appear in the physical island map.
                if pad.copper.is_none() {
                    if let Some(&index) = pad.net_membership.and_then(|membership| by_membership.get(&membership)) {
                        rows[index].pads_unchecked += 1;
                    }
                    continue;
                }
                let Some(&island) = presentation.copper.pads.get(&(footprint.id.clone(), pad.number.clone())) else { continue };
                let Some(layers) = island_layers.get(&island) else { continue };
                let Some(Some(membership)) = presentation.net_memberships.get(island) else { continue };
                let Some(&index) = by_membership.get(membership) else { continue };
                let row = &mut rows[index];
                let mut checked = false;
                let mut unchecked = false;
                for &layer in layers {
                    let Some(land) = pad.copper_land_on(layer) else { continue };
                    // Polygon sizes are envelopes; pad-owned artwork can also change material
                    // without changing the base size. Neither is a measured land width.
                    let ordinary = matches!(land.shape, PadShape::Rectangle | PadShape::RoundedRectangle | PadShape::Circle | PadShape::Oval);
                    if !ordinary || land.analytic_material().is_some() {
                        unchecked = true;
                        continue;
                    }
                    let Some(&(Some(required), _)) = row.layers.get(&layer) else {
                        unchecked = true;
                        continue;
                    };
                    checked = true;
                    let smallest = land.size_nm.0.min(land.size_nm.1);
                    if !is_neck(smallest, required) {
                        continue;
                    }
                    row.pad_entries += 1;
                    let item = format!("{}:{}", footprint.id, pad.number);
                    findings.push(json!({
                        "kind": "pad_entry",
                        "message": format!(
                            "Pad {item} is {smallest} nm across at its narrowest; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate)."
                        ),
                        "items": [item],
                        "detail": {
                            "net": row.net,
                            "layer": layer,
                            "layer_class": facts.class(layer).as_str(),
                            "footprint": footprint.id,
                            "component": footprint.component,
                            "pad": pad.number,
                            "actual_width_nm": smallest,
                            "pad_min_dimension_nm": smallest,
                            "required_width_nm": required,
                            "location": land.center,
                            "basis": "current_intent",
                            "source": row.source,
                        },
                    }));
                }
                if unchecked {
                    row.pads_unchecked += 1;
                } else if checked {
                    row.pads_checked += 1;
                }
            }
        }

        // Filled pours: check applicable current filled copper by net and layer, and mark
        // authored zones whose current fill is unavailable so they never pass cleanly.
        let by_net: BTreeMap<Uuid, usize> = rows.iter().enumerate().filter(|(_, row)| row.scanned()).map(|(index, row)| (row.net, index)).collect();
        let transitions = vias::scan(view, &presentation, fill.clone(), &by_membership, &mut rows, &mut findings);
        let transition_count = rows.iter().map(|row| row.vias.checked).sum::<usize>();
        match fill {
            Some(fill) => {
                let mut zone_pad_keys: BTreeSet<(usize, Uuid)> = BTreeSet::new();
                for zone in &fill.zones {
                    if !zone.islands.is_empty()
                        && let Some(&index) = by_net.get(&zone.net)
                        && let Some(membership) = rows[index].membership
                    {
                        zone_pad_keys.insert((membership, zone.layer));
                    }
                }
                let mut zone_pads: BTreeMap<(usize, Uuid), Result<Vec<PadCopper>, String>> = BTreeMap::new();
                if !zone_pad_keys.is_empty() {
                    for footprint in view.footprints() {
                        for pad in &footprint.pads {
                            let Some(membership) = pad.net_membership else { continue };
                            for &(_, layer) in zone_pad_keys.range((membership, Uuid::nil())..=(membership, Uuid::max())) {
                                let Some(land) = pad.copper_land_on(layer) else { continue };
                                let entry = zone_pads.entry((membership, layer)).or_insert_with(|| Ok(Vec::new()));
                                if let Ok(list) = entry {
                                    match pad_region(&land).and_then(|region| {
                                        let bounds = region.bounds_nm().ok_or_else(|| "Pad copper has no bounds".to_owned())?;
                                        Ok((region, bounds))
                                    }) {
                                        Ok(item) => list.push(item),
                                        Err(error) => *entry = Err(error),
                                    }
                                }
                            }
                        }
                    }
                }
                for zone in &fill.zones {
                    let Some(&index) = by_net.get(&zone.net) else { continue };
                    if zone.islands.is_empty() {
                        continue;
                    }
                    let row = &mut rows[index];
                    let Some(&(Some(required), _)) = row.layers.get(&zone.layer) else {
                        row.zones_unknown += zone.islands.len();
                        if row.unknown_status.is_none() {
                            let status = row.layers.get(&zone.layer).and_then(|(_, report)| report["status"].as_str()).unwrap_or("unknown_thickness");
                            row.unknown_status = Some(status.to_owned());
                        }
                        continue;
                    };
                    let same_net_pads = match row.membership.and_then(|membership| zone_pads.get(&(membership, zone.layer))) {
                        Some(Ok(pads)) => pads.as_slice(),
                        Some(Err(_)) => {
                            row.zones_unchecked += zone.islands.len();
                            continue;
                        }
                        None => &[],
                    };
                    for island in &zone.islands {
                        match pour_neck(&island.region, required, same_net_pads) {
                            Ok(Some((actual_width_nm, location))) => {
                                row.zones_checked += 1;
                                row.pour_necks += 1;
                                findings.push(json!({
                                    "kind": "pour_neck",
                                    "message": format!(
                                        "Filled zone {} narrows to {actual_width_nm} nm; the net's authored current needs at least {required} nm on this layer (IPC-2221A estimate).",
                                        zone.id
                                    ),
                                    "items": [zone.id.to_string()],
                                    "detail": {
                                        "net": row.net,
                                        "zone": zone.id,
                                        "layer": zone.layer,
                                        "layer_class": facts.class(zone.layer).as_str(),
                                        "actual_width_nm": actual_width_nm,
                                        "required_width_nm": required,
                                        "location": location,
                                        "basis": "current_intent",
                                        "source": row.source,
                                    },
                                }));
                            }
                            Ok(None) => row.zones_checked += 1,
                            Err(_) => row.zones_unchecked += 1,
                        }
                    }
                }
            }
            None => {
                for zone in view.zones() {
                    if let Some(&index) = by_net.get(&zone.net) {
                        rows[index].zones_unchecked += zone.layers.len().max(1);
                    }
                }
            }
        }

        let totals = json!({
            "nets_with_intent": rows.len(),
            "nets_scanned": rows.iter().filter(|row| row.scanned()).count(),
            "segments_checked": rows.iter().map(|row| row.segments_checked).sum::<usize>(),
            "route_conflicts": rows.iter().map(|row| row.route_conflicts).sum::<usize>(),
            "routes_unresolved": rows.iter().map(|row| row.routes_unresolved).sum::<usize>(),
            "segments_unknown": rows.iter().map(|row| row.segments_unknown).sum::<usize>(),
            "necks": rows.iter().map(|row| row.necks).sum::<usize>(),
            "pads_checked": rows.iter().map(|row| row.pads_checked).sum::<usize>(),
            "pads_unchecked": rows.iter().map(|row| row.pads_unchecked).sum::<usize>(),
            "pad_entries": rows.iter().map(|row| row.pad_entries).sum::<usize>(),
            "zones_checked": rows.iter().map(|row| row.zones_checked).sum::<usize>(),
            "zones_unchecked": rows.iter().map(|row| row.zones_unchecked).sum::<usize>(),
            "zones_unknown": rows.iter().map(|row| row.zones_unknown).sum::<usize>(),
            "pour_necks": rows.iter().map(|row| row.pour_necks).sum::<usize>(),
            "nets_without_intent": nets_without_intent,
            "via_transitions_checked": transition_count,
            "via_shortfalls": rows.iter().map(|row| row.vias.shortfalls).sum::<usize>(),
            "nets_with_unchecked_vias": rows.iter().filter(|row| row.vias.unchecked.is_some()).count(),
        });
        // Findings are the actionable rows, so they are listed first from half the shared
        // budget and net rows fill the remainder, matching the track-capacity report.
        let total_findings = findings.len();
        let total_nets = rows.len();
        let listed_findings = total_findings.min(MAX_LISTED / 2);
        let listed_nets = total_nets.min(MAX_LISTED - listed_findings);
        let nets: Vec<Value> = rows.iter().take(listed_nets).map(|row| row.to_json(&facts, &stack)).collect();
        Ok(json!({
            "revision": self.revision(),
            "current_necks": {
                "version": NECK_REPORT_VERSION,
                "board": board,
                "method": {
                    "name": "ipc2221a_fig6_4_v1",
                    "formula": "I = k * temperature_rise^0.44 * area_mil^0.725, solved for the smallest whole-nanometre width at each layer's copper thickness",
                    "constants": {"outer_k": IPC2221_K_OUTER, "inner_k": IPC2221_K_INNER},
                    "requirement": "authored maximum continuous current and allowed temperature rise of each net; net intent over class intent, conflicting classes are reported and never tie-broken",
                    "thickness": "finished copper thickness, else the stated base foil, named per layer; never a weight conversion",
                    "sources": [
                        "IPC-2221B figure 6-4 current-capacity chart",
                        "https://www.smps.us/pcb-calculator.html",
                        "https://projectslearner.com/pcb-design/trace-width-current-ipc2221"
                    ],
                    "checked": ["tracks", "arc_tracks", "pad_entry", "filled_zones", "vias"],
                    "not_checked": ["branch_currents", "thermal_coupling"],
                    "via_barrel": vias::method(),
                    "pad_coverage": "rectangular, rounded rectangular, circular and oval lands without added copper artwork; other entered lands count as unchecked, and failed pad artwork projection refuses the check",
                    "assumption": "each routed segment, entered pad, filled zone island and layer change carries the net's full authored current; an estimate that does not establish ampacity"
                },
                "via_transitions_omitted": transition_count - transitions.len(),
                "via_transitions": transitions,
                "nets": nets,
                "net_total": total_nets,
                "nets_omitted": total_nets - listed_nets,
                "findings": findings.into_iter().take(listed_findings).collect::<Vec<_>>(),
                "finding_total": total_findings,
                "findings_omitted": total_findings - listed_findings,
                "totals": totals,
            }
        }))
    }
}

#[cfg(test)]
mod tests;
