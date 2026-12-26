//! Bounded, read-only inspection of one board region.
//!
//! An agent planning or verifying a local edit needs the copper near one spot, not the whole
//! project. This module filters the current immutable board snapshot by a rectangle in board
//! nanometres, optional copper layer and optional object kinds, and returns stable IDs and the
//! geometry needed to address them in edit commands. Replies are paged by record count and by
//! serialized bytes; a continuation is tied to the revision that produced it.
//!
//! Selection is a linear scan of the snapshot. Straight tracks and vias are tested exactly
//! against the rectangle (round-ended copper of their width or diameter); footprints, pads,
//! arcs and zones are selected when their conservative copper bounding box meets it; pad
//! boxes cover the effective copper of the pad stack on the requested layer, or on every layer.

use super::view::{BoardView, CopperLayers, FootprintView, PadLand, PadView};
use crate::{CommandError, Session, schematic::Point};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Inspect the objects of one board that meet a rectangle.
pub const INSPECT_REGION: &str = "pcb.inspect_region";

/// Version of the region report contract, raised when the record shapes change.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Records per page when `limit` is omitted.
pub const DEFAULT_LIMIT: u64 = 200;
/// Largest accepted `limit`.
pub const MAX_LIMIT: u64 = 1000;
/// Serialized bytes of the page's `objects` when `max_bytes` is omitted.
pub const DEFAULT_MAX_BYTES: u64 = 32_000;
/// Largest accepted `max_bytes`. The envelope adds less than 1 KiB, so every page stays far
/// below the live editor's 16 MiB reply limit.
pub const MAX_MAX_BYTES: u64 = 1_000_000;
/// Smallest accepted `max_bytes`: one maximal zone record fits.
pub const MIN_MAX_BYTES: u64 = 16_000;

/// Object kinds in reply order.
pub const KINDS: [&str; 6] = ["footprints", "pads", "tracks", "arcs", "vias", "zones"];

/// Axis-aligned rectangle in board nanometres, inclusive on every edge.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    min: (f64, f64),
    max: (f64, f64),
}

impl Rect {
    /// Parse `{min:{x_nm,y_nm}, max:{x_nm,y_nm}}`; `min` must not exceed `max` on either axis.
    /// Points are validated by the catalog first; this returns None for any other shape.
    fn parse(value: &Value) -> Option<(Point, Point)> {
        let min: Point = serde_json::from_value(value.get("min")?.clone()).ok()?;
        let max: Point = serde_json::from_value(value.get("max")?.clone()).ok()?;
        (crate::wire::valid_point(&min) && crate::wire::valid_point(&max) && min.x_nm <= max.x_nm && min.y_nm <= max.y_nm).then_some((min, max))
    }

    fn from_points(min: Point, max: Point) -> Self {
        Self { min: (min.x_nm as f64, min.y_nm as f64), max: (max.x_nm as f64, max.y_nm as f64) }
    }

    /// Whether a `[min_x, min_y, max_x, max_y]` box meets this rectangle, edges included.
    fn meets(&self, b: [f64; 4]) -> bool {
        b[0] <= self.max.0 && b[2] >= self.min.0 && b[1] <= self.max.1 && b[3] >= self.min.1
    }

    /// Whether a `[min_x, min_y, max_x, max_y]` box lies wholly inside this rectangle.
    fn contains(&self, b: [f64; 4]) -> bool {
        b[0] >= self.min.0 && b[2] <= self.max.0 && b[1] >= self.min.1 && b[3] <= self.max.1
    }

    /// Distance from a point to this rectangle; zero inside or on an edge.
    fn distance_to_point(&self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.min.0 - x).max(0.).max(x - self.max.0);
        let dy = (self.min.1 - y).max(0.).max(y - self.max.1);
        dx.hypot(dy)
    }

    /// Distance from segment `a`–`b` to this rectangle; zero when the segment enters it.
    /// The segment either crosses an edge (checked by clipping) or its nearest approach is at
    /// one of its ends or at a rectangle corner.
    fn distance_to_segment(&self, a: (f64, f64), b: (f64, f64)) -> f64 {
        if self.clips(a, b) {
            return 0.;
        }
        let corners = [self.min, (self.max.0, self.min.1), self.max, (self.min.0, self.max.1)];
        corners
            .into_iter()
            .map(|c| point_segment_distance(c, a, b))
            .chain([self.distance_to_point(a), self.distance_to_point(b)])
            .fold(f64::INFINITY, f64::min)
    }

    /// Liang–Barsky clip: whether any point of segment `a`–`b` lies in the rectangle.
    fn clips(&self, a: (f64, f64), b: (f64, f64)) -> bool {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (mut t0, mut t1) = (0f64, 1f64);
        for (p, q) in [(-dx, a.0 - self.min.0), (dx, self.max.0 - a.0), (-dy, a.1 - self.min.1), (dy, self.max.1 - a.1)] {
            if p == 0. {
                if q < 0. {
                    return false;
                }
            } else {
                let t = q / p;
                if p < 0. {
                    t0 = t0.max(t);
                } else {
                    t1 = t1.min(t);
                }
                if t0 > t1 {
                    return false;
                }
            }
        }
        true
    }
}

/// Distance from point `p` to segment `a`–`b`.
fn point_segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0. { 0. } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0., 1.) };
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

/// Box of a set of points, or None when empty.
fn points_box(points: impl IntoIterator<Item = Point>) -> Option<[f64; 4]> {
    points.into_iter().fold(None, |acc: Option<[f64; 4]>, p| {
        let (x, y) = (p.x_nm as f64, p.y_nm as f64);
        Some(acc.map_or([x, y, x, y], |b| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]))
    })
}

/// Round a box outward to whole nanometres for the reply.
fn box_json(b: [f64; 4]) -> Value {
    json!({"min":{"x_nm":b[0].floor() as i64,"y_nm":b[1].floor() as i64},"max":{"x_nm":b[2].ceil() as i64,"y_nm":b[3].ceil() as i64}})
}

/// Effective copper lands of a pad, resolved by the shared pad-stack view: the land on the
/// requested layer (none when the pad has no copper there or its override omits it), or every
/// distinct effective land when no layer is requested. Omitted overrides contribute nothing.
fn pad_lands(pad: &PadView, layer: Option<Uuid>) -> Vec<PadLand> {
    match layer {
        Some(layer) => pad.copper_land_on(layer).into_iter().collect(),
        None => pad.copper_lands().collect(),
    }
}

/// Copper bounding box of a pad's effective lands, including pad-owned analytic copper beyond
/// the land corners (`PadLand::bounds_points`), or None when it has no copper on the
/// requested layer. A legacy center-only marker has no land and is boxed at its centre when no
/// layer is requested, because its copper is not known to be on any particular layer.
fn pad_box(pad: &PadView, layer: Option<Uuid>) -> Option<[f64; 4]> {
    let lands = pad_lands(pad, layer);
    if lands.is_empty() {
        return (layer.is_none() && pad.copper.is_none()).then(|| points_box([pad.center])).flatten();
    }
    points_box(lands.iter().flat_map(|land| land.bounds_points()))
}

/// Resolved copper layers of a pad; None for an unconfigured or marker pad.
fn pad_layers(pad: &PadView) -> Option<&[Uuid]> {
    match pad.copper_layers.as_ref()? {
        CopperLayers::Resolved { layers, .. } => Some(layers),
        CopperLayers::Unconfigured { .. } => None,
    }
}

/// Pad geometry for the record. With a layer filter it is the effective land on that layer;
/// otherwise it is the default land, followed by `copper_overrides` listing each layer whose
/// land differs from it (null where the override omits copper).
fn pad_geometry(pad: &PadView, layer: Option<Uuid>) -> Value {
    let land = match layer {
        Some(layer) => pad.copper_land_on(layer),
        None => pad.default_copper_land(),
    };
    let mut value = match land {
        Some(land) => json!({
            "center": land.center,
            "corners": land.corners,
            "size_nm": [land.size_nm.0, land.size_nm.1],
            "shape": land.shape,
            "corner_radius_nm": land.corner_radius_nm,
        }),
        None => json!({"center": pad.center, "corners": null, "size_nm": [0, 0], "shape": pad.shape, "corner_radius_nm": 0}),
    };
    if layer.is_none() && !pad.copper_overrides().is_empty() {
        value["copper_overrides"] =
            json!(pad.copper_overrides().iter().map(|(layer, land)| json!({"layer": layer, "land": land})).collect::<Vec<_>>());
    }
    value
}

/// Parsed and validated request.
struct Request {
    rect: Rect,
    bounds: (Point, Point),
    layer: Option<Uuid>,
    kinds: [bool; 6],
    offset: usize,
    limit: usize,
    max_bytes: usize,
}

impl Request {
    /// Read the catalog-checked parameters. A continuation (`offset` above zero) must name the
    /// revision of the page that produced it, so pages never silently mix two snapshots; the
    /// shared stale-revision check has already refused a mismatched one. The layer must be a
    /// copper layer of the addressed board.
    fn parse(view: BoardView<'_>, params: &Value) -> Result<Self, CommandError> {
        let bounds = params
            .get("bounds")
            .and_then(Rect::parse)
            .ok_or_else(|| CommandError::InvalidParams("bounds needs min and max points with min no greater than max on each axis".into()))?;
        let layer = match params.get("layer").and_then(Value::as_str) {
            None => None,
            Some(text) => {
                let id = Uuid::parse_str(text).map_err(|_| CommandError::InvalidParams("layer must be a copper layer UUID".into()))?;
                let copper = view
                    .setup()
                    .is_some_and(|setup| setup.layers().iter().any(|record| record.id == id && record.purpose == super::setup::LayerPurpose::Copper));
                if !copper {
                    return Err(CommandError::InvalidParams(format!("layer {id} is not a copper layer of this board")));
                }
                Some(id)
            }
        };
        let mut kinds = [true; 6];
        if let Some(list) = params.get("kinds").and_then(Value::as_array) {
            kinds = [false; 6];
            for kind in list.iter().filter_map(Value::as_str) {
                let index = KINDS.iter().position(|k| *k == kind).ok_or_else(|| CommandError::InvalidParams(format!("unknown kind {kind}")))?;
                kinds[index] = true;
            }
        }
        let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
        if offset > 0 && params.get("expected_revision").is_none() {
            return Err(CommandError::InvalidParams("a continuation needs expected_revision from the page that returned its offset".into()));
        }
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(DEFAULT_LIMIT);
        let max_bytes = params.get("max_bytes").and_then(Value::as_u64).unwrap_or(DEFAULT_MAX_BYTES);
        Ok(Self {
            rect: Rect::from_points(bounds.0, bounds.1),
            bounds,
            layer,
            kinds,
            offset: usize::try_from(offset).unwrap_or(usize::MAX),
            limit: limit as usize,
            max_bytes: max_bytes as usize,
        })
    }

    fn wants(&self, kind: &str) -> bool {
        KINDS.iter().position(|k| *k == kind).is_some_and(|i| self.kinds[i])
    }
}

/// One selected object before serialization: its kind and a builder for its record. Records
/// are built only for the requested page, so a large region costs a scan and one page.
type Candidate<'v> = Box<dyn Fn() -> Value + 'v>;

/// Relation of an object's copper box to the region.
fn relation(rect: &Rect, b: [f64; 4]) -> &'static str {
    if rect.contains(b) { "inside" } else { "crossing" }
}

/// Collect every selected object in reply order: kind order of [`KINDS`], then board storage
/// order (footprints in placement order, pads by footprint then pad, copper and zones as
/// stored). The order is a function of the snapshot alone, so pages of one revision partition
/// the full result.
fn select<'v>(
    view: BoardView<'v>,
    request: &'v Request,
    footprints: &'v [FootprintView<'v>],
    nets: &'v BTreeMap<Uuid, String>,
) -> Vec<Candidate<'v>> {
    let rect = request.rect;
    let layer = request.layer;
    let mut out: Vec<Candidate<'v>> = Vec::new();
    let net_of = move |id: Uuid| -> Value { json!(nets.get(&id)) };
    if request.wants("footprints") {
        for footprint in footprints {
            // The union of the pads' effective copper on the requested layer, or on every layer.
            let b = footprint
                .pads
                .iter()
                .filter_map(|pad| pad_box(pad, layer))
                .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
            let Some(b) = b.or_else(|| layer.is_none().then(|| points_box([footprint.position])).flatten()) else { continue };
            if rect.meets(b) {
                out.push(Box::new(move || {
                    json!({
                        "kind": "footprint",
                        "id": footprint.id,
                        "component": (!footprint.component.is_empty()).then_some(&footprint.component),
                        "reference": footprint.reference,
                        "value": footprint.value,
                        "definition": footprint.definition,
                        "position": footprint.position,
                        "rotation": footprint.rotation,
                        "bottom": footprint.bottom,
                        "locked": footprint.locked,
                        "pad_count": footprint.pads.len(),
                        "copper_bounds": box_json(b),
                        "relation": relation(&rect, b),
                    })
                }));
            }
        }
    }
    if request.wants("pads") {
        for footprint in footprints {
            for pad in &footprint.pads {
                let Some(b) = pad_box(pad, layer) else { continue };
                if rect.meets(b) {
                    out.push(Box::new(move || {
                        let mut value = json!({
                            "kind": "pad",
                            "footprint": footprint.id,
                            "reference": footprint.reference,
                            "pad": pad.number,
                            "layers": pad_layers(pad),
                            "through_hole": pad.through_hole,
                            "drill_nm": pad.drill_nm,
                            "net": pad.net,
                            "copper_bounds": box_json(b),
                            "relation": relation(&rect, b),
                        });
                        if let (Some(record), Value::Object(geometry)) = (value.as_object_mut(), pad_geometry(pad, layer)) {
                            record.extend(geometry);
                        }
                        value
                    }));
                }
            }
        }
    }
    if request.wants("tracks") {
        for track in view.tracks().iter().filter(|t| layer.is_none_or(|l| t.layer == l)) {
            let half = track.width_nm as f64 / 2.;
            let (a, b) = ((track.start.x_nm as f64, track.start.y_nm as f64), (track.end.x_nm as f64, track.end.y_nm as f64));
            if rect.distance_to_segment(a, b) <= half {
                let bx = [a.0.min(b.0) - half, a.1.min(b.1) - half, a.0.max(b.0) + half, a.1.max(b.1) + half];
                out.push(Box::new(move || {
                    let mut value = track.inspect();
                    value["kind"] = json!("track");
                    value["net"] = net_of(track.id);
                    value["relation"] = json!(relation(&rect, bx));
                    value
                }));
            }
        }
    }
    if request.wants("arcs") {
        for arc in view.arc_tracks().iter().filter(|a| layer.is_none_or(|l| a.layer == l)) {
            let Ok(geometry) = super::arc::geometry::ArcGeometry::from_track(arc) else { continue };
            let b = geometry.bounds();
            if rect.meets(b) {
                out.push(Box::new(move || {
                    let mut value = json!(arc);
                    value["kind"] = json!("arc");
                    value["net"] = net_of(arc.id);
                    value["copper_bounds"] = box_json(b);
                    value["relation"] = json!(relation(&rect, b));
                    value
                }));
            }
        }
    }
    if request.wants("vias") {
        for via in view.vias().iter().filter(|via| layer.is_none_or(|layer| via.reaches(layer))) {
            let radius = via.diameter_nm as f64 / 2.;
            let at = (via.at.x_nm as f64, via.at.y_nm as f64);
            if rect.distance_to_point(at) <= radius {
                let b = [at.0 - radius, at.1 - radius, at.0 + radius, at.1 + radius];
                out.push(Box::new(move || {
                    let mut value = via.inspect();
                    value["kind"] = json!("via");
                    value["net"] = net_of(via.id);
                    value["relation"] = json!(relation(&rect, b));
                    value
                }));
            }
        }
    }
    if request.wants("zones") {
        for zone in view.zones().iter().filter(|z| layer.is_none_or(|l| z.on_layer(l))) {
            let Some(b) = points_box(zone.points.iter().copied()) else { continue };
            if rect.meets(b) {
                out.push(Box::new(move || {
                    let mut value = zone.inspect();
                    value["kind"] = json!("zone");
                    value["net_state"] = json!(view.zone_net_state(zone.net));
                    value["copper_bounds"] = box_json(b);
                    value["relation"] = json!(relation(&rect, b));
                    value
                }));
            }
        }
    }
    out
}

impl Session {
    /// Inspect one board region without changing revision, history or saved bytes. The result
    /// remains available when MCP suppresses ordinary project inspection.
    ///
    /// Pages hold at most `limit` records and at most `max_bytes` of serialized records, but
    /// always at least one record while any remain, so every page makes progress. `next` holds
    /// the parameters for the following page, including the revision it must still match.
    /// Boards with active teardrops, or whose copper nets cannot be resolved, are refused with
    /// `Unavailable` before any record is listed.
    pub(crate) fn region_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(board).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        // Catalog validation already refuses teardrop boards for every copper read; refuse here
        // too so a direct caller can never receive a partial page with unresolved nets.
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        let request = Request::parse(view, params)?;
        let footprints: Vec<FootprintView<'_>> =
            if request.wants("footprints") || request.wants("pads") { view.footprints().collect() } else { Vec::new() };
        let nets = if request.wants("tracks") || request.wants("arcs") || request.wants("vias") {
            view.copper_nets().map_err(CommandError::Unavailable)?
        } else {
            BTreeMap::new()
        };
        let selected = select(view, &request, &footprints, &nets);
        let total = selected.len();
        let start = request.offset.min(total);
        let mut objects = Vec::new();
        let mut bytes = 0usize;
        let mut counts = BTreeMap::<String, usize>::new();
        for build in selected.iter().skip(start) {
            if objects.len() >= request.limit {
                break;
            }
            let record = build();
            let size = serde_json::to_vec(&record).map_or(0, |bytes| bytes.len()) + 1;
            if !objects.is_empty() && bytes + size > request.max_bytes {
                break;
            }
            bytes += size;
            *counts.entry(record["kind"].as_str().unwrap_or_default().to_owned()).or_default() += 1;
            objects.push(record);
        }
        let end = start + objects.len();
        let revision = self.revision();
        let next = (end < total).then(|| json!({"offset": end, "expected_revision": revision}));
        let reply = json!({
            "revision": revision,
            "region": {
                "version": REPORT_VERSION,
                "board": board.board,
                "bounds": {"min": request.bounds.0, "max": request.bounds.1},
                "layer": request.layer,
                "kinds": KINDS.iter().zip(request.kinds).filter(|(_, on)| *on).map(|(k, _)| *k).collect::<Vec<_>>(),
                "total": total,
                "offset": start,
                "returned": objects.len(),
                "returned_by_kind": counts,
                "bytes": bytes,
                "next": next,
                "objects": objects,
            }
        });
        Ok(reply)
    }
}

#[cfg(test)]
mod tests;
