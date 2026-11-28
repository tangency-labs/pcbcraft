//! Read-only geometric reference coverage for one straight conductor and a selected profile.

use pcbcraft_geometry::planar::{Operation, Regions};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{fill::Fill, track::Track};
use crate::{CommandError, Point, Session};

mod return_via;

/// Inspect one straight track against its selected profile and already resolved zone copper.
pub const INSPECT: &str = "pcb.inspect_reference_coverage";
const MAX_SCANNED_ISLANDS: usize = 4096;
const MAX_CANDIDATES: usize = 32;
const MAX_BOUNDARY_EDGES: usize = 16_384;

#[derive(Debug, Serialize)]
struct EdgeMarginFinding {
    measured_nm: i64,
    centerline_offset_nm: i64,
    centerline_point: Point,
}

/// Retain only expected copper near a query envelope, failing rather than truncating the scan.
fn nearby(fill: &Fill, layer: Uuid, net: Uuid, bounds: [f64; 4]) -> impl Iterator<Item = Result<&Regions, String>> {
    fill.zones
        .iter()
        .filter(move |zone| zone.layer == layer && zone.net == net)
        .flat_map(|zone| &zone.islands)
        .take(MAX_SCANNED_ISLANDS + 1)
        .enumerate()
        .filter_map(move |(index, island)| {
            if index >= MAX_SCANNED_ISLANDS {
                return Some(Err("Reference coverage exceeds the supported island scan limit.".into()));
            }
            let b = island.region.bounds_nm()?;
            (b[0] <= bounds[2] && b[2] >= bounds[0] && b[1] <= bounds[3] && b[3] >= bounds[1]).then_some(Ok(&island.region))
        })
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct Gap {
    start_offset_nm: i64,
    length_nm: i64,
    start: Point,
    end: Point,
}

struct Shaft {
    origin: [i64; 2],
    end: [i64; 2],
    axis: [f64; 2],
    length: f64,
    radius_nm: f64,
    material: Regions,
}

impl Shaft {
    /// Reuse the represented copper capsule, including half-nanometre radii. Projection is
    /// clipped to the path between the endpoints so the round caps add no length.
    fn new(track: &Track) -> Result<Self, String> {
        let origin = [track.start.x_nm, track.start.y_nm];
        let end = [track.end.x_nm, track.end.y_nm];
        let delta = [(end[0] - origin[0]) as f64, (end[1] - origin[1]) as f64];
        let length = delta[0].hypot(delta[1]);
        let radius_nm = track.width_nm as f64 / 2.;
        let material = Regions::rounded_core(&[origin, end], radius_nm).map_err(|err| err.to_string())?;
        Ok(Self { origin, end, axis: delta.map(|value| value / length), length, radius_nm, material })
    }

    /// Convert a longitudinal distance to an integer-nanometre board point on the centerline.
    fn point_at(&self, distance: f64) -> Point {
        let [x_nm, y_nm] = std::array::from_fn(|axis| (self.origin[axis] as f64 + distance * self.axis[axis]).round() as i64);
        Point { x_nm, y_nm }
    }

    /// Report the union of longitudinal projections of uncovered faces. An offset belongs
    /// to a gap when some part of the conductor's width there lacks expected copper.
    fn gaps(&self, uncovered: &Regions) -> Result<Vec<Gap>, String> {
        let mut spans: Vec<_> = uncovered
            .projected_spans_nm(self.origin, self.end)
            .map_err(|err| err.to_string())?
            .into_iter()
            .filter_map(|span| {
                let [start, end] = span.map(|offset| offset.clamp(0., self.length).round() as i64);
                (start < end).then_some([start, end])
            })
            .collect();
        spans.sort_unstable();
        let mut merged: Vec<[i64; 2]> = Vec::new();
        for [start, end] in spans {
            if let Some(last) = merged.last_mut().filter(|last| start <= last[1]) {
                last[1] = last[1].max(end);
            } else {
                merged.push([start, end]);
            }
        }
        Ok(merged
            .into_iter()
            .map(|[start, end]| Gap {
                start_offset_nm: start,
                length_nm: end - start,
                start: self.point_at((start as f64).min(self.length)),
                end: self.point_at((end as f64).min(self.length)),
            })
            .collect())
    }

    /// Subtract only actual retained material on the selected layer/net. Missing or wrong-net
    /// material never makes a gap disappear. Refuse an over-budget request rather than returning
    /// an incomplete result or scheduling a refill on the caller's thread.
    fn check(&self, fill: &Fill, layer: Uuid, net: Uuid) -> Result<Vec<Gap>, String> {
        let mut uncovered = self.material.clone();
        let bounds = self.material.bounds_nm().ok_or("Missing conductor geometry.")?;
        for (index, region) in nearby(fill, layer, net, bounds).enumerate() {
            let region = region?;
            if index >= MAX_CANDIDATES {
                return Err("Reference coverage exceeds the supported local clipping limit.".into());
            }
            if region.covers_box(bounds).map_err(|err| err.to_string())? {
                return Ok(Vec::new());
            }
            uncovered = uncovered.boolean(region, Operation::Difference).map_err(|err| err.to_string())?;
            if uncovered.is_empty() {
                return Ok(Vec::new());
            }
        }
        self.gaps(&uncovered)
    }

    /// Measure the nearest actual outer/void contour from the conductor edge,
    /// including round caps. A same-net seam inside the union is not an edge.
    fn edge_margin(&self, fill: &Fill, layer: Uuid, net: Uuid, minimum_nm: i64) -> Result<Option<EdgeMarginFinding>, String> {
        if minimum_nm == 0 {
            return Ok(None);
        }
        let [x0, y0, x1, y1] = self.material.bounds_nm().ok_or("Missing conductor geometry.")?;
        let margin = minimum_nm as f64;
        let bounds = [x0 - margin, y0 - margin, x1 + margin, y1 + margin];
        let mut regions = Vec::new();
        for region in nearby(fill, layer, net, bounds) {
            let region = region?;
            if region.covers_box(bounds).map_err(|err| err.to_string())? {
                return Ok(None);
            }
            if regions.len() == MAX_CANDIDATES {
                return Err("Reference edge margin exceeds the supported local union limit.".into());
            }
            regions.push(region.clone());
        }
        let copper = Regions::union_all(&regions).map_err(|err| err.to_string())?;
        let (distance_nm, offset_nm) = copper
            .boundary_distance_to_segment_nm(self.origin, self.end, MAX_BOUNDARY_EDGES)
            .map_err(|err| err.to_string())?
            .ok_or("No reference boundary is available.")?;
        let measured_nm = (distance_nm - self.radius_nm).max(0.).round() as i64;
        Ok((measured_nm < minimum_nm).then(|| EdgeMarginFinding {
            measured_nm,
            centerline_offset_nm: offset_nm.round() as i64,
            centerline_point: self.point_at(offset_nm),
        }))
    }

    /// Keep validated gap results even when the optional, bounded edge query cannot finish.
    fn measured(&self, fill: &Fill, layer: Uuid, net: Uuid, minimum_nm: Option<i64>) -> Value {
        match self.check(fill, layer, net) {
            Ok(gaps) => {
                let mut result = json!({"state":"measured","gaps":gaps});
                if let Some(minimum_nm) = minimum_nm {
                    result["edge_margin"] = if !gaps.is_empty() {
                        json!({"state":"coverage_gap","minimum_nm":minimum_nm})
                    } else {
                        match self.edge_margin(fill, layer, net, minimum_nm) {
                            Ok(finding) => json!({"state":"measured","minimum_nm":minimum_nm,"finding":finding}),
                            Err(message) => json!({"state":"unavailable","minimum_nm":minimum_nm,"message":message}),
                        }
                    };
                }
                result
            }
            Err(message) => json!({"state":"unavailable","message":message}),
        }
    }
}

/// Read a command-catalog UUID without relying on a previous validator to guarantee it.
fn id(params: &Value, key: &str) -> Result<Uuid, CommandError> {
    params[key]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| CommandError::InvalidParams(format!("{key} must be a non-nil UUID")))
}

impl Session {
    /// Resolve explicit track and profile identities against the addressed board. Pending,
    /// stale, failed, or removed fills cannot give a geometric result; the query starts no
    /// calculation of fill and takes no document edit or history lock.
    pub(crate) fn reference_coverage(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let track_id = id(params, "track")?;
        let profile_id = id(params, "profile")?;
        let minimum_nm = params.get("minimum_edge_margin_nm").and_then(Value::as_i64);
        let track = view
            .tracks()
            .binary_search_by_key(&track_id, |track| track.id)
            .ok()
            .and_then(|index| view.tracks().get(index))
            .ok_or_else(|| CommandError::InvalidParams("Unknown straight track on this board.".into()))?;
        let profile = project
            .board
            .impedance_profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .ok_or_else(|| CommandError::InvalidParams("Unknown impedance profile on this board.".into()))?;
        let report = |result: Value| {
            json!({"revision":self.revision(),"reference_coverage":{
                "board":target,"track":track_id,"profile":profile_id,"signal_layer":track.layer,
                "method":"straight_track_zone_geometry","result":result,
            }})
        };
        let unavailable = |message: &str| report(json!({"state":"unavailable","message":message}));
        let Some(mapping) = profile.layers.iter().find(|mapping| mapping.signal == track.layer) else {
            return Ok(unavailable("The profile has no mapping for this signal layer."));
        };
        let references =
            [("above", mapping.reference_above, mapping.reference_above_net), ("below", mapping.reference_below, mapping.reference_below_net)];
        if references.iter().all(|(_, layer, _)| layer.is_none()) {
            return Ok(unavailable("No reference layer is declared for this signal layer."));
        }
        let fill = match view.filled_zones() {
            Some(Ok(fill)) => fill,
            Some(Err(message)) => return Ok(unavailable(&message)),
            None => return Ok(unavailable("No current zone fill is available. Pour copper before inspecting coverage.")),
        };
        let shaft = match Shaft::new(track) {
            Ok(shaft) => shaft,
            Err(message) => return Ok(unavailable(&message)),
        };
        let by_reference: Vec<_> = references
            .into_iter()
            .filter_map(|(side, layer, net)| {
                let layer = layer?;
                let result = match net {
                    None => json!({"state":"unavailable","message":"No expected net is bound to this reference layer."}),
                    Some(net) if project.zone_net_state(net) != "active" => {
                        json!({"state":"unavailable","message":"The expected reference net is not active."})
                    }
                    Some(net) => shaft.measured(&fill, layer, net, minimum_nm),
                };
                Some(json!({"side":side,"layer":layer,"expected_net":net,"result":result}))
            })
            .collect();
        let mut result = json!({"state":"evaluated","track_length_nm":shaft.length.round() as i64,"references":by_reference});
        if let Some(limit_nm) = params.get("maximum_return_via_distance_nm").and_then(Value::as_i64) {
            result["return_via_distance"] = return_via::inspect(view, &fill, track, profile, limit_nm);
        }
        Ok(report(result))
    }
}

#[cfg(test)]
mod tests;
