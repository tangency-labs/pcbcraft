//! Ephemeral, same-build worker transport; native document codecs retain model authority.
//! The host keeps session/view/revision authority separately from this byte exchange.
use super::*;
use crate::persistence::{Documents, decode_documents, encode_documents};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    target: BoardTarget,
    documents: BTreeMap<String, String>,
    source: String,
    diagnostics: Option<super::super::rules::Values>,
}
#[derive(Serialize)]
struct Response {
    version: u32,
    source: String,
    result: Result<WireFill, String>,
    diagnostics: Option<Vec<Problem>>,
}

// Keep the source and partition together until validated. All consumers of a worker
// response get the same checks, including callers without a live cache slot.
impl<'de> Deserialize<'de> for Response {
    /// Deserialize a worker response envelope and validate the fill partition on `Ok` results.
    ///
    /// Successful [`WireFill`] payloads are verified with [`validate_partition`] against the
    /// envelope's `source` before returning; `Err` results bypass partition validation so worker
    /// errors pass through unchanged. Callers must still verify that `response.source` matches the
    /// requested source bundle.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Envelope {
            version: u32,
            source: String,
            result: Result<WireFill, String>,
            diagnostics: Option<Vec<Problem>>,
        }
        let Envelope { version, source, result, diagnostics } = Envelope::deserialize(deserializer)?;
        if let Ok(wire) = &result {
            validate_partition(wire, &source).map_err(serde::de::Error::custom)?;
        }
        Ok(Self { version, source, result, diagnostics })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireFill {
    board: BoardTarget,
    zones: Vec<WireZone>,
    problems: Vec<Problem>,
    pads: Vec<((String, String), usize)>,
    tracks: BTreeMap<Uuid, usize>,
    vias: BTreeMap<Uuid, usize>,
    #[serde(default)]
    arcs: BTreeMap<Uuid, usize>,
    members: Vec<Vec<usize>>,
    partition_digest: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireZone {
    id: Uuid,
    net: Uuid,
    layer: Uuid,
    islands: Vec<WireIsland>,
    dropped: usize,
    removed: Vec<RemovedIsland>,
    clearance_nm: i64,
    edge_clearance_nm: i64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireIsland {
    region: Vec<u8>,
    mesh: DisplayMesh,
    contacts: Vec<usize>,
    component: IslandComponent,
}

/// Bind a request to the full canonical native source bundle and explicit physical board.
fn digest(target: BoardTarget, documents: &BTreeMap<String, String>, diagnostics: Option<super::super::rules::Values>) -> Result<String, String> {
    let encoded = serde_json::to_vec(&(target, documents, diagnostics)).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(encoded)))
}

/// Validated same-source worker material plus optional checker preparation.
struct Accepted {
    fill: Result<Arc<Fill>, String>,
    diagnostics: Option<Vec<Problem>>,
}

/// The longest request a worker reads, in bytes of JSON. The sender checks it too, because the
/// worker's refusal can't name its source and would be taken for a foreign response.
const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// A smaller limit for tests, which need no huge project to pass it.
    pub(in crate::board) static TEST_REQUEST_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_REQUEST_BYTES) };
}

/// Refuse a request that a worker would not read, on either side of the exchange.
fn check_request_size(request: &str) -> Result<(), String> {
    #[cfg(test)]
    let limit = TEST_REQUEST_LIMIT.get();
    #[cfg(not(test))]
    let limit = MAX_REQUEST_BYTES;
    if request.len() > limit { Err("Fill worker request exceeds its bound.".into()) } else { Ok(()) }
}

/// Encode a one-shot worker request for an immutable snapshot without touching any live slot.
/// Returns `(source_hash, json_payload)` so callers validate the matching response.
pub(in crate::board) fn encode_snapshot_request(
    snapshot: &Arc<crate::Project>,
    target: BoardTarget,
    diagnostics: Option<super::super::rules::Values>,
) -> Result<(String, String), String> {
    let documents = encode_documents(snapshot.clone())?
        .into_iter()
        .map(|(path, bytes)| String::from_utf8(bytes).map(|text| (path, text)).map_err(|e| e.to_string()))
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let source = digest(target, &documents, diagnostics)?;
    let payload =
        serde_json::to_string(&Request { version: 1, target, documents, source: source.clone(), diagnostics }).map_err(|e| e.to_string())?;
    check_request_size(&payload)?;
    Ok((source, payload))
}

/// Validate and decode a one-shot worker response against its snapshot and source digest.
pub(in crate::board) fn decode_snapshot_response(
    snapshot: &crate::Project,
    target: BoardTarget,
    expected_source: &str,
    response: &str,
    canceled: Option<&AtomicBool>,
) -> Result<(Option<Arc<Fill>>, Vec<Problem>), String> {
    if response.len() > 128 * 1024 * 1024 {
        return Err("Fill worker response exceeds its bound.".into());
    }
    super::check_cancel(canceled)?;
    let response: Response = serde_json::from_str(response).map_err(|e| e.to_string())?;
    if response.version != 1 || response.source != expected_source {
        return Err("Obsolete or foreign fill worker response.".into());
    }
    let view = snapshot.board_view(target).ok_or("Missing fill source board.")?;
    match response.result {
        Ok(wire) => {
            let diagnostics = response.diagnostics.ok_or("Fill worker omitted checker diagnostics.")?;
            let fill = Arc::new(decode_fill(wire, view)?);
            Ok((Some(fill), diagnostics))
        }
        Err(message) => Ok((None, super::unavailable(view, message))),
    }
}

impl FillJob {
    /// Capture one source bundle for an isolated browser worker. This occurs once per started
    /// committed-source job, never once per pointer sample or queued/coalesced replacement.
    ///
    /// # Errors
    /// An obsolete source, or one that can't be encoded or is too large for a worker.
    pub fn worker_request(&mut self) -> Result<String, String> {
        self.worker_request_with_diagnostics(None)
    }

    /// Checkers request zone diagnostics in the same isolated execution as fill geometry.
    pub(crate) fn worker_request_with_diagnostics(&mut self, diagnostics: Option<super::super::rules::Values>) -> Result<String, String> {
        if !self.source.fill_current() {
            return Err("Obsolete pour request.".into());
        }
        let documents = encode_documents(self.source.snapshot.clone())?
            .into_iter()
            .map(|(path, bytes)| String::from_utf8(bytes).map(|text| (path, text)).map_err(|e| e.to_string()))
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let source = digest(self.source.target, &documents, diagnostics)?;
        self.worker_hash = Some(source.clone());
        let request =
            serde_json::to_string(&Request { version: 1, target: self.source.target, documents, source, diagnostics }).map_err(|e| e.to_string())?;
        check_request_size(&request)?;
        Ok(request)
    }

    /// Validate the addressed response before publication and return the captured slot's
    /// canonical result, which may already have been published. The host still checks live authority.
    pub fn accept_worker_response(&mut self, response: &str) -> Result<Option<Arc<Fill>>, String> {
        self.accept_response(response, false)?.fill.map(Some)
    }

    /// [`Self::accept_worker_response`] for a job that only needs the copper in some cases: a
    /// refused calculation is the inner error, which the job reports if it needs the fill.
    ///
    /// # Errors
    /// A malformed, foreign, obsolete or canceled response.
    pub(in crate::board) fn accept_worker_fill(&mut self, response: &str) -> Result<Result<Arc<Fill>, String>, String> {
        Ok(self.accept_response(response, false)?.fill)
    }

    /// Return canonical geometry with diagnostics for that same material, or unavailable-zone
    /// findings for a calculation failure. Malformed, mismatched and stale responses fail.
    pub(crate) fn accept_worker_diagnostics(&mut self, response: &str) -> Result<(Option<Arc<Fill>>, Vec<Problem>), String> {
        let accepted = self.accept_response(response, true)?;
        match accepted.fill {
            Ok(fill) => Ok((Some(fill), accepted.diagnostics.ok_or("Fill worker omitted checker diagnostics.")?)),
            Err(message) => {
                let view = self.source.snapshot.board_view(self.source.target).ok_or("Missing fill source board.")?;
                Ok((None, super::unavailable(view, message)))
            }
        }
    }

    /// Validate source, geometry and required diagnostics before publishing to the captured
    /// slot. If another fill won, a checker may reuse its own diagnostics only for that material.
    fn accept_response(&mut self, response: &str, needs_diagnostics: bool) -> Result<Accepted, String> {
        if response.len() > 128 * 1024 * 1024 {
            return Err("Fill worker response exceeds its bound.".into());
        }
        super::check_cancel(Some(&self.cancellation()))?;
        if !self.source.fill_current() {
            return Err("Obsolete pour response.".into());
        }
        let response: Response = serde_json::from_str(response).map_err(|e| e.to_string())?;
        if response.version != 1 || self.worker_hash.as_ref() != Some(&response.source) {
            return Err("Obsolete or foreign fill worker response.".into());
        }
        let result = match response.result {
            Ok(wire) => Ok(Arc::new(decode_fill(wire, self.source.snapshot.board_view(self.source.target).ok_or("Missing fill source board.")?)?)),
            Err(message) => Err(message),
        };
        if needs_diagnostics && result.is_ok() && response.diagnostics.is_none() {
            return Err("Fill worker omitted checker diagnostics.".into());
        }
        super::check_cancel(Some(&self.cancellation()))?;
        if !self.source.fill_current() {
            return Err("Obsolete pour response.".into());
        }
        let canonical = self.slot.get_or_init(|| result.clone());
        if needs_diagnostics && let Ok(fill) = canonical {
            match &result {
                Ok(calculated) if Arc::ptr_eq(fill, calculated) || same_material(fill, calculated) => {}
                _ => return Err("Fill worker diagnostics do not match the published material; check again.".into()),
            }
        }
        Ok(Accepted { fill: canonical.clone(), diagnostics: response.diagnostics })
    }
}

/// Compare the exact profiles, zone reports and connectivity used by v1 diagnostics, not display
/// tessellation. A losing checker's diagnostics can only be
/// used with the winner if all compared material agrees.
fn same_material(a: &Fill, b: &Fill) -> bool {
    a.board == b.board
        && a.copper == b.copper
        && a.members == b.members
        && a.connectivity().eq(b.connectivity())
        && a.problems == b.problems
        && a.zones.len() == b.zones.len()
        && a.zones.iter().zip(&b.zones).all(|(x, y)| {
            (x.id, x.net, x.layer, x.dropped, x.clearance_nm, x.edge_clearance_nm)
                == (y.id, y.net, y.layer, y.dropped, y.clearance_nm, y.edge_clearance_nm)
                && x.removed == y.removed
                && x.islands.len() == y.islands.len()
                && x.islands.iter().zip(&y.islands).all(|(m, n)| m.region == n.region && m.contacts == n.contacts)
        })
}

/// Run entirely inside an isolated worker/module. Malformed requests return a response error;
/// a WASM abort/trap is caught by the JavaScript host, which retires that worker instance.
pub fn execute(request: &str) -> String {
    execute_reporting(request, &mut |_| {})
}

/// Execute a worker request, notifying its host after each complete zone evaluation.
pub fn execute_reporting(request: &str, report: &mut dyn FnMut(usize)) -> String {
    let mut run = || -> Result<Response, String> {
        check_request_size(request)?;
        let request: Request = serde_json::from_str(request).map_err(|e| e.to_string())?;
        if request.version != 1 || digest(request.target, &request.documents, request.diagnostics)? != request.source {
            return Err("Incompatible fill worker source.".into());
        }
        let documents: Documents = request.documents.into_iter().map(|(path, text)| (path, text.into_bytes())).collect();
        let mut diagnostics = None;
        let result = decode_documents(&documents).and_then(|project| {
            let view = project.board_view(request.target).ok_or("Unknown fill worker board.")?;
            let filled = view.fill_reporting(report)?;
            if let Some(rules) = request.diagnostics {
                diagnostics = Some(super::diagnostics(view, &BoardGeometry::try_with_arcs(view)?, rules));
            }
            encode_fill(filled.as_ref(), &request.source)
        });
        Ok(Response { version: 1, source: request.source, result, diagnostics })
    };
    let response = run().unwrap_or_else(|error| Response { version: 1, source: String::new(), result: Err(error), diagnostics: None });
    serde_json::to_string(&response)
        .unwrap_or_else(|_| "{\"version\":1,\"source\":\"\",\"result\":{\"Err\":\"Fill response encoding failed\"}}".into())
}

impl Fill {
    /// Encode complete same-build fill geometry, connectivity and diagnostics for exact comparison.
    /// This is the ephemeral worker representation, not a native document format.
    pub fn comparison_bytes(&self) -> Result<Vec<u8>, String> {
        // Compare payloads with a fixed source tag, independent of any worker request.
        serde_json::to_vec(&encode_fill(self, "comparison")?).map_err(|e| e.to_string())
    }
}

/// Round display-mesh coordinates to whole nanometres (matching the canvas) so every value is
/// an exact integer in `f64` and survives JSON transport without floating-point drift or `-0.0`.
fn canonical_mesh(mesh: &DisplayMesh) -> Result<DisplayMesh, String> {
    let round = |v: f64| {
        if v.is_finite() && v.abs() <= pcbcraft_units::MAX_LENGTH_NM as f64 {
            Ok((v.round() as i64) as f64)
        } else {
            Err("Invalid fill worker display mesh.".to_owned())
        }
    };
    let vertices_nm = mesh.vertices_nm.iter().map(|&[x, y]| Ok([round(x)?, round(y)?])).collect::<Result<Vec<_>, String>>()?;
    Ok(DisplayMesh { vertices_nm, triangles: mesh.triangles.clone() })
}

/// Keep transport independent of JSON's object-key limitations for tuple-addressed pads.
fn encode_fill(fill: &Fill, source: &str) -> Result<WireFill, String> {
    let zones = fill
        .zones
        .iter()
        .enumerate()
        .map(|(z, zone)| {
            let islands = zone
                .islands
                .iter()
                .enumerate()
                .map(|(i, island)| {
                    Ok(WireIsland {
                        component: fill.island_component(z, i).ok_or("Missing fill partition.")?,
                        region: island.region.worker_bytes().map_err(|e| e.to_string())?,
                        mesh: canonical_mesh(&island.mesh)?,
                        contacts: island.contacts.clone(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(WireZone {
                id: zone.id,
                net: zone.net,
                layer: zone.layer,
                islands,
                dropped: zone.dropped,
                removed: zone.removed.clone(),
                clearance_nm: zone.clearance_nm,
                edge_clearance_nm: zone.edge_clearance_nm,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut wire = WireFill {
        partition_digest: String::new(),
        board: fill.board,
        zones,
        problems: fill.problems.clone(),
        pads: fill.copper.pads.iter().map(|(key, value)| (key.clone(), *value)).collect(),
        tracks: fill.copper.tracks.clone(),
        vias: fill.copper.vias.clone(),
        arcs: fill.copper.arcs.clone(),
        members: fill.members.clone(),
    };
    wire.partition_digest = partition_digest(&wire, source)?;
    Ok(wire)
}

/// Detect accidental substitution even between two otherwise valid, contact-free islands,
/// including display-mesh swaps within a zone. This is an integrity check for the same-build
/// worker, not authentication of another host.
fn partition_digest(wire: &WireFill, source: &str) -> Result<String, String> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(source, &wire.pads, &wire.tracks, &wire.vias, &wire.arcs, &wire.members)).map_err(|e| e.to_string())?;
    for zone in &wire.zones {
        serde_json::to_writer(&mut hash, &(zone.id, zone.net, zone.layer, zone.islands.len())).map_err(|e| e.to_string())?;
        for island in &zone.islands {
            serde_json::to_writer(
                &mut hash,
                &(island.component, &island.contacts, island.region.len(), island.mesh.vertices_nm.len(), island.mesh.triangles.len()),
            )
            .map_err(|e| e.to_string())?;
            hash.update(&island.region);
            for &[x, y] in &island.mesh.vertices_nm {
                hash.update(x.to_bits().to_le_bytes());
                hash.update(y.to_bits().to_le_bytes());
            }
            for &[a, b, c] in &island.mesh.triangles {
                hash.update(a.to_le_bytes());
                hash.update(b.to_le_bytes());
                hash.update(c.to_le_bytes());
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Each island has one required tag. Copper groups need at least one contact somewhere,
/// not necessarily here; zone-only groups are densely numbered and cannot cross a layer.
/// All collection sizes are bounded by the response byte gate before parsing, then by these
/// aggregate limits before indexing. Never size a table by a received component or node ID.
fn validate_partition(wire: &WireFill, source: &str) -> Result<(), String> {
    const MAX: usize = 1_000_000;
    if wire.zones.len() > super::super::zones::MAX_FILLED_LAYERS
        || wire.members.len() > MAX
        || wire.members.iter().map(Vec::len).sum::<usize>() > MAX
        || wire.zones.iter().map(|zone| zone.islands.len()).sum::<usize>() > MAX
        || wire.zones.iter().flat_map(|zone| &zone.islands).map(|island| island.contacts.len()).sum::<usize>() > MAX
    {
        return Err("Fill worker partition exceeds its bound.".into());
    }
    let mut floating = Vec::new();
    let mut backed = BTreeMap::new();
    for zone in &wire.zones {
        for island in &zone.islands {
            if island.mesh.vertices_nm.len() > MAX
                || island.mesh.triangles.len() > MAX
                || island.mesh.vertices_nm.iter().flatten().any(|v| !v.is_finite() || v.abs() > pcbcraft_units::MAX_LENGTH_NM as f64)
                || island.mesh.triangles.iter().flatten().any(|i| *i as usize >= island.mesh.vertices_nm.len())
            {
                return Err("Invalid fill worker display mesh.".into());
            }
            match island.component {
                IslandComponent::Floating(id) => {
                    if id == floating.len() {
                        floating.push(zone.layer);
                    }
                    if !island.contacts.is_empty() || floating.get(id) != Some(&zone.layer) {
                        return Err("Invalid fill worker floating component.".into());
                    }
                }
                IslandComponent::Copper(id) => {
                    let members = wire.members.get(id).ok_or("Invalid fill worker component.")?;
                    if island.contacts.windows(2).any(|pair| pair[0] >= pair[1])
                        || island.contacts.iter().any(|node| members.binary_search(node).is_err())
                    {
                        return Err("Invalid fill worker component contact.".into());
                    }
                    *backed.entry(id).or_insert(false) |= !island.contacts.is_empty();
                }
            }
        }
    }
    if backed.values().any(|present| !present) || wire.partition_digest != partition_digest(wire, source)? {
        return Err("Inconsistent fill worker island partition.".into());
    }
    Ok(())
}

/// Refuse malformed geometry or connectivity indices before they reach a canvas/query caller.
/// Each `(zone, layer)` entry must name a layer of an active authored zone with the same net,
/// at most once, and every layer of every active zone must be present.
fn decode_fill(wire: WireFill, view: BoardView<'_>) -> Result<Fill, String> {
    if wire.board != view.target {
        return Err("Invalid fill worker result owner.".into());
    }
    let mut seen = BTreeSet::new();
    let mut zones = Vec::new();
    let mut island_components = Vec::new();
    for zone in wire.zones {
        if !seen.insert((zone.id, zone.layer))
            || !view.zones().iter().any(|authored| {
                authored.id == zone.id && authored.net == zone.net && authored.on_layer(zone.layer) && view.zone_net_state(authored.net) == "active"
            })
        {
            return Err("Invalid fill worker zone identity.".into());
        }
        if zone.removed.len() != zone.dropped
            || zone.removed.iter().any(|removed| {
                !removed.area_nm2.is_finite()
                    || removed.area_nm2 < 0.0
                    || removed.bounds_nm.iter().any(|v| !v.is_finite() || v.abs() > pcbcraft_units::MAX_LENGTH_NM as f64)
            })
        {
            return Err("Invalid fill worker island removal report.".into());
        }
        island_components.push(zone.islands.iter().map(|island| island.component).collect());
        let mut islands = Vec::new();
        for island in zone.islands {
            islands.push(Island {
                region: Regions::from_worker_bytes(&island.region).map_err(|e| e.to_string())?,
                mesh: island.mesh,
                contacts: island.contacts,
            });
        }
        zones.push(ZoneFill {
            id: zone.id,
            net: zone.net,
            layer: zone.layer,
            islands,
            dropped: zone.dropped,
            removed: zone.removed,
            clearance_nm: zone.clearance_nm,
            edge_clearance_nm: zone.edge_clearance_nm,
        });
    }
    // Every layer of every active zone has exactly one entry.
    if seen.len() != view.zones().iter().filter(|zone| view.zone_net_state(zone.net) == "active").map(|zone| zone.layers.len()).sum::<usize>() {
        return Err("Fill worker omitted an active zone.".into());
    }
    if wire.tracks.keys().copied().collect::<BTreeSet<_>>() != view.tracks().iter().map(|track| track.id).collect()
        || wire.vias.keys().copied().collect::<BTreeSet<_>>() != view.vias().iter().map(|via| via.id).collect()
        || wire.arcs.keys().copied().collect::<BTreeSet<_>>() != view.arc_tracks().iter().map(|arc| arc.id).collect()
    {
        return Err("Invalid fill worker copper addresses.".into());
    }
    let pad_count = wire.pads.len();
    let copper = Copper { pads: wire.pads.into_iter().collect(), tracks: wire.tracks, vias: wire.vias, arcs: wire.arcs };
    if copper.pads.len() != pad_count {
        return Err("Duplicate fill worker pad address.".into());
    }
    if copper
        .pads
        .values()
        .chain(copper.tracks.values())
        .chain(copper.vias.values())
        .chain(copper.arcs.values())
        .any(|index| *index >= wire.members.len())
    {
        return Err("Invalid fill worker copper membership.".into());
    }
    let mut fill = Fill { board: wire.board, zones, problems: wire.problems, copper, members: wire.members, island_components };
    connectivity::classify(&mut fill, view, &super::super::track::lands(view), true)?;
    Ok(fill)
}
