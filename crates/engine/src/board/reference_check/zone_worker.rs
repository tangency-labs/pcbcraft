//! Same-build isolated transport for the zone-fill method only. The worker never has a Session.
use super::*;
use crate::board::fill::IslandComponent;
use pcbcraft_geometry::planar::Regions;
use std::{
    collections::BTreeSet,
    fmt,
    io::{self, Write},
};

const VERSION: u32 = 2;
// More complex outers retain the existing metered serialization path, never an unbounded scan.
const OUTER_SCAN_LIMIT: usize = 256;
// Extra margin for the independently built capsule on host vs worker.
const PROJECTION_PAD_NM: f64 = 2.;
/// Maximum manifest bytes accepted by the isolated reference transport.
pub const MAX_MANIFEST_BYTES: usize = 2 * 1024;
/// Maximum bytes of one transferable analytic island.
pub const MAX_CHUNK_BYTES: usize = 256 * 1024;
/// Maximum combined bytes of all analytic island chunks in a request.
pub const MAX_ISLAND_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of ordered island chunks in a request.
pub const MAX_ISLANDS: usize = 16_384;
/// Maximum bytes of a typed worker result before decoding.
pub const MAX_REPORT_BYTES: usize = 128 * 1024;
// Request nonce, ordinal (u16), zone UUID, net UUID, and graph component tag and ID (u32).
const ISLAND_HEADER: usize = 16 + 39;

/// Transport/admission failures are not geometric results or incomplete proofs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneWorkerError {
    /// The method needs physical data not supported by this transport.
    UnsupportedMethod,
    /// The owner or isolated computation canceled the query.
    Canceled,
    /// The original authored source or its fill authority changed.
    Stale,
    /// The source or reply exceeded a transport resource bound.
    Limit,
    /// The wire shape, correlation, or provenance was not valid for this query.
    Invalid,
}

impl fmt::Display for ZoneWorkerError {
    /// Use a bounded transport message without embedding an arbitrary incoming payload.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedMethod => "Isolated reference checks support zone fill only.",
            Self::Canceled => "Reference check canceled.",
            Self::Stale => "The reference evidence changed; check again.",
            Self::Limit => "The isolated reference check exceeded its transport size bound.",
            Self::Invalid => "Invalid isolated reference request or response.",
        })
    }
}

impl std::error::Error for ZoneWorkerError {}

/// One bounded unit of host preparation. Append island chunks in exactly this order.
pub enum ZoneWorkerDispatch {
    /// A zone boundary was visited without emitting any bytes; more work may remain.
    Pending,
    /// Transfer this one chunk without waiting for the rest to be encoded.
    Island(Vec<u8>),
    /// Preparation is complete; send manifest plus ordered chunks in one worker request.
    /// `None` means every row was already an observation, so no worker is needed.
    Complete { manifest: Option<Vec<u8>> },
}

/// Owner-side continuation over already captured evidence. Does not hold encoded chunks.
pub struct ZoneWorkerPreparation {
    host: ZoneWorkerHost,
    cursor: Cursor,
    budget: SizeBudget,
    projection: [f64; 4],
    state: PreparationState,
}

/// Host-only publication state. Dropping it discards any unsent or late report.
pub struct ZoneWorkerHost {
    job: Job,
    nonce: Uuid,
    rows: Vec<HostRow>,
}

struct HostRow {
    spec: RowSpec,
    // Net first so host checks can address a complete expected-net range without a scan.
    // This is captured provenance, not a second graph or a worker-supplied identity map.
    provenance: BTreeSet<(Uuid, Uuid, Option<IslandComponent>)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PreparationState {
    #[default]
    Open,
    Complete,
    Failed,
}

#[derive(Default)]
struct Cursor {
    row: usize,
    computed: usize,
    zone: usize,
    island: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct SizeBudget {
    count: usize,
    bytes: usize,
}

impl SizeBudget {
    /// Both ends enforce the same record count, total bytes and per-chunk size.
    fn charge(&mut self, bytes: usize) -> Result<(), ZoneWorkerError> {
        if bytes > self.chunk_limit()? {
            return Err(ZoneWorkerError::Limit);
        }
        self.count += 1;
        self.bytes += bytes;
        Ok(())
    }

    /// Bound producer serialization before it allocates or copies excess bytes.
    fn chunk_limit(&self) -> Result<usize, ZoneWorkerError> {
        if self.count == MAX_ISLANDS || MAX_ISLAND_BYTES - self.bytes < ISLAND_HEADER {
            return Err(ZoneWorkerError::Limit);
        }
        Ok(MAX_CHUNK_BYTES.min(MAX_ISLAND_BYTES - self.bytes))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    nonce: Uuid,
    track: Track,
    rows: Vec<RowSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "basis", rename_all = "snake_case", deny_unknown_fields)]
enum RowSpec {
    NoAuthoredZones,
    Retained { net: Uuid, islands: usize },
}

/// Computation rows only, in manifest order. This is not a published `Report`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneWorkerReport {
    version: u32,
    nonce: Uuid,
    rows: Vec<ComputedRow>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputedRow {
    index: usize,
    result: Result<Coverage, String>,
}

impl Job {
    /// Move a fresh zone-fill job into isolated preparation without changing its captured
    /// authority. Finished material is not supported; never use this refusal to run inline.
    pub fn into_zone_worker(self) -> Result<ZoneWorkerPreparation, ZoneWorkerError> {
        if self.method != Method::ZoneFill {
            return Err(ZoneWorkerError::UnsupportedMethod);
        }
        if self.total != self.pending.len() {
            return Err(ZoneWorkerError::Invalid);
        }
        check_canceled(&self.canceled)?;
        let rows = self
            .pending
            .as_slice()
            .iter()
            .filter_map(|(_, target, basis)| {
                let spec = match basis {
                    Basis::NoAuthoredZones => RowSpec::NoAuthoredZones,
                    Basis::CurrentFill(_) => RowSpec::Retained { net: target.net, islands: 0 },
                    Basis::Observation(_) => return None,
                };
                Some(HostRow { spec, provenance: BTreeSet::new() })
            })
            .collect();
        let nonce = crate::fresh_id().map_err(|_| ZoneWorkerError::Invalid)?;
        let projection = track_envelope(&self.track);
        Ok(ZoneWorkerPreparation {
            host: ZoneWorkerHost { job: self, nonce, rows },
            cursor: Cursor::default(),
            budget: SizeBudget::default(),
            projection,
            state: PreparationState::Open,
        })
    }
}

impl ZoneWorkerPreparation {
    /// Authority that the browser owner must retain through scheduling and publication.
    pub fn source(&self) -> &Source {
        self.host.source()
    }

    /// Set this flag to cancel before the next preparation unit or while waiting for a reply.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.host.cancellation()
    }

    /// Check live authority, then visit one row/zone boundary or serialize one bounded
    /// region. The caller may batch units under a time budget and must release already
    /// copied chunks on error or cancellation. An error terminates this continuation.
    pub fn advance(&mut self, session: &Session) -> Result<ZoneWorkerDispatch, ZoneWorkerError> {
        if self.state != PreparationState::Open {
            return Err(ZoneWorkerError::Invalid);
        }
        let result = self.host.check_current(session).and_then(|()| self.advance_current());
        self.state = match &result {
            Ok(ZoneWorkerDispatch::Complete { .. }) => PreparationState::Complete,
            Ok(_) => PreparationState::Open,
            Err(_) => PreparationState::Failed,
        };
        result
    }

    /// Extract the one-shot accepting host only after the complete marker has been emitted.
    pub fn into_host(self) -> Result<ZoneWorkerHost, ZoneWorkerError> {
        if self.state != PreparationState::Complete {
            return Err(ZoneWorkerError::Invalid);
        }
        Ok(self.host)
    }

    /// Preserve fill result order. A distant island still spends the same ordered scan units
    /// but needs only its checked envelope; unselected layers are never encoded.
    fn advance_current(&mut self) -> Result<ZoneWorkerDispatch, ZoneWorkerError> {
        let Some((_, target, basis)) = self.host.job.pending.as_slice().get(self.cursor.row) else {
            let manifest = if self.host.rows.is_empty() {
                None
            } else {
                let track = Track { locked: false, ..self.host.job.track.clone() };
                let rows = self.host.rows.iter().map(|row| row.spec).collect();
                Some(encode_bounded(&Manifest { version: VERSION, nonce: self.host.nonce, track, rows }, MAX_MANIFEST_BYTES)?)
            };
            return Ok(ZoneWorkerDispatch::Complete { manifest });
        };
        match basis {
            Basis::Observation(_) => self.cursor.row += 1,
            Basis::NoAuthoredZones => {
                self.cursor.row += 1;
                self.cursor.computed += 1;
            }
            Basis::CurrentFill(fill) => match fill.zones.get(self.cursor.zone) {
                None => {
                    self.cursor.row += 1;
                    self.cursor.computed += 1;
                    self.cursor.zone = 0;
                }
                Some(zone) => {
                    if zone.layer == target.layer
                        && let Some(island) = zone.islands.get(self.cursor.island)
                    {
                        let mut record = coverage::ZoneIsland::from_fill(fill, self.cursor.zone, zone, self.cursor.island, island);
                        if let Some(envelope) = island.region.bounded_outer_bounds_nm(OUTER_SCAN_LIMIT).filter(|b| wire_outside(*b, self.projection))
                        {
                            record.material = coverage::IslandMaterial::OutsideProjection(envelope);
                            record.component = None;
                        }
                        let bytes = encode_island(record, self.host.nonce, self.budget.count, self.budget.chunk_limit()?)?;
                        self.budget.charge(bytes.len())?;
                        self.cursor.island += 1;
                        let row = &mut self.host.rows[self.cursor.computed];
                        if let RowSpec::Retained { islands, .. } = &mut row.spec {
                            *islands += 1;
                        }
                        if matches!(record.material, coverage::IslandMaterial::Profile(_)) {
                            row.provenance.insert((record.net, record.zone, record.component));
                        }
                        return Ok(ZoneWorkerDispatch::Island(bytes));
                    }
                    self.cursor.zone += 1;
                    self.cursor.island = 0;
                }
            },
        }
        Ok(ZoneWorkerDispatch::Pending)
    }
}

impl ZoneWorkerHost {
    /// Same original Source as native/headless; this never derives authority from wire IDs.
    pub fn source(&self) -> &Source {
        self.job.source()
    }

    /// The shared owner-side cancellation flag; browser cancellation also terminates the worker.
    pub fn cancellation(&self) -> Arc<AtomicBool> {
        self.job.cancellation()
    }

    /// Consume the accepting host and assemble a report once, using only the original row
    /// targets, observations, revision, profile, and fill stamp. `None` is allowed only for
    /// observation-only dispatches. Malformed or obsolete replies produce no report.
    pub fn accept(mut self, session: &Session, response: Option<ZoneWorkerReport>) -> Result<(Source, Report), ZoneWorkerError> {
        self.check_current(session)?;
        let rows: Vec<_> = match response {
            None if self.rows.is_empty() => Vec::new(),
            Some(report) if !self.rows.is_empty() && report.version == VERSION && report.nonce == self.nonce => {
                if report.rows.len() != self.rows.len()
                    || !report
                        .rows
                        .iter()
                        .zip(&self.rows)
                        .enumerate()
                        .all(|(index, (computed, row))| computed.index == index && valid_row(&computed.result, row, &self.job.track))
                {
                    return Err(ZoneWorkerError::Invalid);
                }
                report.rows.into_iter().map(|row| row.result).collect()
            }
            _ => return Err(ZoneWorkerError::Invalid),
        };
        let mut evaluated = rows.into_iter();
        for (side, reference, basis) in self.job.pending.by_ref() {
            let evidence = match basis {
                Basis::Observation(evidence) => evidence,
                _ => geometry_evidence(evaluated.next().ok_or(ZoneWorkerError::Invalid)?),
            };
            self.job.rows.push(ResultRow { side, reference, evidence });
        }
        self.check_current(session)?;
        let report = self.job.take_report().ok_or(ZoneWorkerError::Stale)?;
        Ok((self.job.source, report))
    }

    /// Check cancellation separately so the owner can distinguish it from source revocation.
    fn check_current(&self, session: &Session) -> Result<(), ZoneWorkerError> {
        check_canceled(&self.job.canceled)?;
        if !self.source().is_current(session) {
            return Err(ZoneWorkerError::Stale);
        }
        Ok(())
    }
}

impl ZoneWorkerReport {
    /// Serialize only bounded calculated rows for the same-build bridge.
    pub fn encode(&self) -> Result<Vec<u8>, ZoneWorkerError> {
        encode_bounded(self, MAX_REPORT_BYTES)
    }

    /// Check the ephemeral reply cap and version before host correlation/provenance checks.
    pub fn decode(bytes: &[u8]) -> Result<Self, ZoneWorkerError> {
        let report: Self = decode_bounded(bytes, MAX_REPORT_BYTES)?;
        if report.version != VERSION || report.nonce.is_nil() || !(1..=2).contains(&report.rows.len()) {
            return Err(ZoneWorkerError::Invalid);
        }
        Ok(report)
    }
}

/// Decode a bounded single request and run precisely the native zone-coverage proof. Worker
/// cancellation yields no partial reply; no cache, project documents, or pour is needed.
pub fn evaluate_zone_worker(manifest: &[u8], chunks: &[Vec<u8>], canceled: &AtomicBool) -> Result<ZoneWorkerReport, ZoneWorkerError> {
    check_canceled(canceled)?;
    let manifest: Manifest = decode_bounded(manifest, MAX_MANIFEST_BYTES)?;
    let mut budget = SizeBudget::default();
    if chunks.len() > MAX_ISLANDS {
        return Err(ZoneWorkerError::Limit);
    }
    for chunk in chunks {
        check_canceled(canceled)?;
        budget.charge(chunk.len())?;
    }
    if manifest.version != VERSION
        || manifest.nonce.is_nil()
        || manifest.track.validate().is_err()
        || manifest.track.locked
        || !(1..=2).contains(&manifest.rows.len())
    {
        return Err(ZoneWorkerError::Invalid);
    }
    let projection = track_envelope(&manifest.track);
    let mut chunks = chunks.iter().enumerate();
    let mut rows = Vec::with_capacity(manifest.rows.len());
    for (index, spec) in manifest.rows.into_iter().enumerate() {
        check_canceled(canceled)?;
        let result = match spec {
            RowSpec::NoAuthoredZones => coverage::analyze_no_authored_zones(&manifest.track, canceled),
            RowSpec::Retained { net, islands } => {
                if net.is_nil() || islands > chunks.len() {
                    return Err(ZoneWorkerError::Invalid);
                }
                let islands = chunks
                    .by_ref()
                    .take(islands)
                    .map(|(ordinal, bytes)| {
                        check_canceled(canceled)?;
                        decode_island(bytes, manifest.nonce, ordinal, projection)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                coverage::analyze_islands(islands.iter().map(DecodedIsland::view), &manifest.track, net, Some(canceled))
            }
        };
        check_canceled(canceled)?;
        rows.push(ComputedRow { index, result });
    }
    if chunks.len() != 0 {
        return Err(ZoneWorkerError::Invalid);
    }
    Ok(ZoneWorkerReport { version: VERSION, nonce: manifest.nonce, rows })
}

/// Cancellation is a transport/lifecycle outcome, not a worker Unavailable evidence row.
fn check_canceled(canceled: &AtomicBool) -> Result<(), ZoneWorkerError> {
    if canceled.load(Ordering::Acquire) { Err(ZoneWorkerError::Canceled) } else { Ok(()) }
}

/// Enforce exact selected-row provenance and the zone-proof result shape before publishing.
fn valid_row(result: &Result<Coverage, String>, row: &HostRow, track: &Track) -> bool {
    use coverage::{FindingKind, Method, State};
    let Ok(geometry) = result else { return result.as_ref().is_err_and(|reason| !reason.is_empty() && reason.len() <= 2_048) };
    let projected = geometry.projected_bounds_nm;
    if !valid_bounds(projected, projected)
        || !matches_track_bounds(projected, track)
        || geometry.fill_basis.is_some()
        || geometry.net_basis.is_some()
        || geometry.findings.len() > coverage::MAX_FINDINGS
        || geometry.matching.len() > coverage::MAX_COMPONENTS
    {
        return false;
    }
    match row.spec {
        RowSpec::NoAuthoredZones => {
            geometry.method == Method::ProjectedTrackCapsuleNoAuthoredZones
                && geometry.state == State::Uncovered
                && geometry.matching.is_empty()
                && !geometry.evidence_truncated
                && geometry.findings.len() == 2
                && geometry
                    .findings
                    .iter()
                    .zip([FindingKind::MissingExpected, FindingKind::NoZoneFill])
                    .all(|(finding, kind)| finding.kind == kind && finding.area_nm2.is_none() && finding.bounds_nm == projected)
        }
        RowSpec::Retained { net, .. } => {
            geometry.method == Method::ProjectedTrackCapsuleZoneFill
                && match geometry.state {
                    State::Covered => geometry.findings.is_empty() && has_expected_island(row, net),
                    State::Uncovered => geometry.findings.first().is_some_and(|finding| finding.kind == FindingKind::MissingExpected),
                    State::Incomplete => geometry.findings.is_empty() && geometry.matching.is_empty() && !geometry.evidence_truncated,
                }
                && geometry.findings.iter().all(|finding| {
                    finding.area_nm2.is_none()
                        && valid_bounds(finding.bounds_nm, projected)
                        && match finding.kind {
                            FindingKind::MissingExpected | FindingKind::NoZoneFill => true,
                            FindingKind::WrongNet { zone, net: foreign } if net != foreign => {
                                row.provenance.range((foreign, zone, None)..).next().is_some_and(|(n, z, _)| *n == foreign && *z == zone)
                            }
                            _ => false,
                        }
                })
                && geometry.matching.iter().all(|matching| {
                    valid_bounds(matching.bounds_nm, projected) && row.provenance.contains(&(net, matching.zone, Some(matching.component)))
                })
                && geometry.matching.iter().map(|matching| matching.component).collect::<BTreeSet<_>>().len() == geometry.matching.len()
        }
    }
}

/// The trusted same-build worker performs the proof. The host rejects a claimed cover
/// when the dispatch did not contain even one possible expected-net source.
fn has_expected_island(row: &HostRow, net: Uuid) -> bool {
    row.provenance.range((net, Uuid::nil(), None)..).next().is_some_and(|(owner, _, _)| *owner == net)
}

/// Outward-rounded analytic extrema of the full-width capsule, independent of kernel readback.
fn track_envelope(track: &Track) -> [f64; 4] {
    let radius = track.width_nm as f64 / 2.;
    [
        (track.start.x_nm.min(track.end.x_nm) as f64 - radius).floor(),
        (track.start.y_nm.min(track.end.y_nm) as f64 - radius).floor(),
        (track.start.x_nm.max(track.end.x_nm) as f64 + radius).ceil(),
        (track.start.y_nm.max(track.end.y_nm) as f64 + radius).ceil(),
    ]
}

/// Accept lightweight records only beyond the common near threshold of the complete capsule.
fn wire_outside(bounds: [f64; 4], track: [f64; 4]) -> bool {
    valid_bounds(
        bounds,
        [
            -(pcbcraft_units::MAX_LENGTH_NM as f64),
            -(pcbcraft_units::MAX_LENGTH_NM as f64),
            pcbcraft_units::MAX_LENGTH_NM as f64,
            pcbcraft_units::MAX_LENGTH_NM as f64,
        ],
    ) && !coverage::IslandMaterial::near(
        bounds,
        [track[0] - PROJECTION_PAD_NM, track[1] - PROJECTION_PAD_NM, track[2] + PROJECTION_PAD_NM, track[3] + PROJECTION_PAD_NM],
    )
}

/// Permit one nanometre of outward rounding on the independent kernel projection.
fn matches_track_bounds(bounds: [f64; 4], track: &Track) -> bool {
    bounds.into_iter().zip(track_envelope(track)).all(|(actual, expected)| (actual - expected).abs() <= 1.)
}

/// Permit one nanometre of outward rounding in an independently clipped analytic witness.
fn valid_bounds(b: [f64; 4], projected: [f64; 4]) -> bool {
    let limit = pcbcraft_units::MAX_LENGTH_NM as f64 + 1.;
    b.iter().all(|value| value.is_finite() && value.abs() <= limit)
        && b[0] <= b[2]
        && b[1] <= b[3]
        && b[0] >= projected[0] - 1.
        && b[1] >= projected[1] - 1.
        && b[2] <= projected[2] + 1.
        && b[3] <= projected[3] + 1.
}

/// Exact geometry is opaque inside each binary chunk; framing avoids JSON byte-array inflation.
fn encode_island(island: coverage::ZoneIsland<'_>, nonce: Uuid, ordinal: usize, limit: usize) -> Result<Vec<u8>, ZoneWorkerError> {
    let mut writer = BoundedWriter::new(limit);
    let (tag, id) = match (island.material, island.component) {
        (coverage::IslandMaterial::OutsideProjection(_), None) => (3, 0),
        (coverage::IslandMaterial::OutsideProjection(_), Some(_)) => return Err(ZoneWorkerError::Invalid),
        (_, None) => (0, 0),
        (_, Some(IslandComponent::Copper(id))) => (1, id),
        (_, Some(IslandComponent::Floating(id))) => (2, id),
    };
    let ordinal = u16::try_from(ordinal).map_err(|_| ZoneWorkerError::Limit)?;
    let id = u32::try_from(id).map_err(|_| ZoneWorkerError::Limit)?;
    let header = writer
        .write_all(nonce.as_bytes())
        .and_then(|()| writer.write_all(&ordinal.to_le_bytes()))
        .and_then(|()| writer.write_all(island.zone.as_bytes()))
        .and_then(|()| writer.write_all(island.net.as_bytes()))
        .and_then(|()| writer.write_all(&[tag]))
        .and_then(|()| writer.write_all(&id.to_le_bytes()));
    header.map_err(|_| writer.error())?;
    match island.material {
        coverage::IslandMaterial::Profile(region) => region.write_exact_worker(&mut writer).map_err(|_| writer.error())?,
        coverage::IslandMaterial::OutsideProjection(bounds) => {
            for bound in bounds {
                writer.write_all(&bound.to_le_bytes()).map_err(|_| writer.error())?;
            }
        }
    }
    Ok(writer.bytes)
}

struct DecodedIsland {
    zone: Uuid,
    net: Uuid,
    component: Option<IslandComponent>,
    material: DecodedMaterial,
}

enum DecodedMaterial {
    Profile(Regions),
    OutsideProjection([f64; 4]),
}

impl DecodedIsland {
    /// Borrow the neutral analytic input consumed by the shared proof.
    fn view(&self) -> coverage::ZoneIsland<'_> {
        let material = match &self.material {
            DecodedMaterial::Profile(region) => coverage::IslandMaterial::Profile(region),
            DecodedMaterial::OutsideProjection(bounds) => coverage::IslandMaterial::OutsideProjection(*bounds),
        };
        coverage::ZoneIsland { zone: self.zone, net: self.net, component: self.component, material }
    }
}

/// Reject foreign request chunks, missing/reordered records and malformed analytic payloads.
fn decode_island(bytes: &[u8], nonce: Uuid, ordinal: usize, projection: [f64; 4]) -> Result<DecodedIsland, ZoneWorkerError> {
    let Some((header, profile)) = bytes.split_first_chunk::<ISLAND_HEADER>() else { return Err(ZoneWorkerError::Invalid) };
    let mut fields = header.as_slice();
    if Uuid::from_bytes(read_field(&mut fields)?) != nonce {
        return Err(ZoneWorkerError::Invalid);
    }
    let encoded_ordinal = u16::from_le_bytes(read_field(&mut fields)?);
    let zone = Uuid::from_bytes(read_field(&mut fields)?);
    let net = Uuid::from_bytes(read_field(&mut fields)?);
    let [tag] = read_field(&mut fields)?;
    let id = u32::from_le_bytes(read_field(&mut fields)?) as usize;
    let component = match tag {
        0 if id == 0 => None,
        1 => Some(IslandComponent::Copper(id)),
        2 => Some(IslandComponent::Floating(id)),
        3 if id == 0 => None,
        _ => return Err(ZoneWorkerError::Invalid),
    };
    if usize::from(encoded_ordinal) != ordinal || zone.is_nil() || net.is_nil() {
        return Err(ZoneWorkerError::Invalid);
    }
    let material = if tag == 3 {
        let mut data = profile;
        let mut bounds = [0.; 4];
        for bound in &mut bounds {
            *bound = f64::from_le_bytes(read_field(&mut data)?);
        }
        if !data.is_empty() || !wire_outside(bounds, projection) {
            return Err(ZoneWorkerError::Invalid);
        }
        DecodedMaterial::OutsideProjection(bounds)
    } else {
        let region = Regions::from_exact_worker_bytes(profile).map_err(|_| ZoneWorkerError::Invalid)?;
        if region.region_count() != 1 {
            return Err(ZoneWorkerError::Invalid);
        }
        DecodedMaterial::Profile(region)
    };
    Ok(DecodedIsland { zone, net, component, material })
}

/// Consume one fixed-width field without unchecked slice indexing.
fn read_field<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], ZoneWorkerError> {
    let (field, rest) = bytes.split_first_chunk().ok_or(ZoneWorkerError::Invalid)?;
    *bytes = rest;
    Ok(*field)
}

struct BoundedWriter {
    bytes: Vec<u8>,
    limit: usize,
    limited: bool,
}

impl BoundedWriter {
    /// Stream JSON directly to a capped buffer, with no full temporary string.
    fn new(limit: usize) -> Self {
        Self { bytes: Vec::new(), limit, limited: false }
    }

    /// Preserve size failure distinctly from representation errors.
    fn error(&self) -> ZoneWorkerError {
        if self.limited { ZoneWorkerError::Limit } else { ZoneWorkerError::Invalid }
    }
}

impl io::Write for BoundedWriter {
    /// Stop serde at the first write beyond the bound, without allocating past it.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit - self.bytes.len() {
            self.limited = true;
            return Err(io::Error::other("reference worker payload is too large"));
        }
        let needed = self.bytes.len() + buf.len();
        if needed > self.bytes.capacity() {
            let capacity = needed.max(self.bytes.capacity().saturating_mul(2)).min(self.limit);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    /// There is no external sink to flush.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Bound successful wire output without first constructing an unrestricted Vec/String.
fn encode_bounded<T: Serialize>(value: &T, limit: usize) -> Result<Vec<u8>, ZoneWorkerError> {
    let mut writer = BoundedWriter::new(limit);
    serde_json::to_writer(&mut writer, value).map_err(|_| writer.error())?;
    Ok(writer.bytes)
}

/// Reject oversized bytes before invoking serde.
fn decode_bounded<T: serde::de::DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, ZoneWorkerError> {
    if bytes.len() > limit {
        return Err(ZoneWorkerError::Limit);
    }
    serde_json::from_slice(bytes).map_err(|_| ZoneWorkerError::Invalid)
}

#[cfg(test)]
mod tests;
