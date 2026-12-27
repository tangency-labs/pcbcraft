//! The bytes of a recovery entry: a snapshot of the project and a journal of the edits made
//! since it. Desktop recovery keeps them in files (`pcbcraft-storage`); the browser keeps the same
//! bytes in its own storage. Neither the format nor its checks depend on where the bytes live.
//!
//! The journal records the documents each edit produced, not just its command, because commands
//! that create objects draw fresh random identities and would not reproduce the same project
//! when run again. Each record still names its command, version and parameters, and carries the
//! hash of the documents before and after, so replay stops at the first record that does not
//! continue the state before it.
//!
//! A journal is the line `pcbcraft-recovery/2`, then frames of a little-endian `u32` payload
//! length, the payload and the payload's SHA-256. The first frame is a JSON header naming the
//! snapshot it continues; every later frame is one edit. A frame cut short by a crash fails its
//! length or hash check and ends the replay before it. A snapshot is the same line and header
//! frame followed by the ordinary packed project archive.

use std::io::{ErrorKind, Read};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    edits::CommittedEdit,
    persistence::{Documents, MAX_DOCUMENTS_BYTES, decode_packed, is_document_path},
};

/// First line of every journal and snapshot. A reader refuses any other version rather than
/// guess at it.
pub const FORMAT: &str = "pcbcraft-recovery/2";
/// [`FORMAT`] with its line end, as it starts every journal and snapshot.
pub const MAGIC: &[u8] = b"pcbcraft-recovery/2\n";
/// Room for the version and framed snapshot header, in addition to the bounded project archive.
pub const SNAPSHOT_OVERHEAD_BYTES: usize = 4096;
/// Maximum payload bytes of a framed recovery header within [`SNAPSHOT_OVERHEAD_BYTES`].
pub const MAX_HEADER_BYTES: usize = SNAPSHOT_OVERHEAD_BYTES - MAGIC.len() - 36;
/// Version recorded for every command until the catalog versions commands individually.
pub const COMMAND_VERSION: u32 = 1;
/// Larger edits, including embedded models outside the document budget, need a snapshot.
pub const MAX_FRAME_BYTES: usize = MAX_DOCUMENTS_BYTES + 16 * 1024 * 1024;

/// Order-sensitive fingerprint of a complete document set, independent of any archive layout.
pub fn documents_sha256(documents: &Documents) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in documents {
        hasher.update(u64::try_from(path.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(u64::try_from(bytes.len()).unwrap_or(u64::MAX).to_le_bytes());
        hasher.update(bytes);
    }
    format!("{:x}", hasher.finalize())
}

/// The snapshot's and journal's first frame. Unknown fields are ignored within format 2.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Header {
    /// The snapshot publication, distinct even when its documents have not changed.
    pub generation: String,
    /// Fingerprint of the snapshot documents the journal continues.
    pub base_sha256: String,
}

/// One committed edit. Unknown fields are ignored so later writers can add fields within
/// format 2; anything a reader must understand needs a new format line.
#[derive(Debug, Deserialize, Serialize)]
pub struct Record {
    pub command: String,
    pub version: u32,
    pub params: Value,
    pub revision: u64,
    pub before_sha256: String,
    pub after_sha256: String,
    /// Documents added or changed by the edit, in the order of their bytes after the metadata.
    pub written: Vec<Written>,
    pub removed: Vec<String>,
}

/// One document a [`Record`] writes, and the length of its bytes.
#[derive(Debug, Deserialize, Serialize)]
pub struct Written {
    pub path: String,
    pub size: usize,
}

/// Wrap `payload` in a length and hash so a torn or damaged frame is detected on reading.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err("Recovery record exceeds its size limit.".to_owned());
    }
    let length = u32::try_from(payload.len()).map_err(|_| "Recovery record exceeds its size limit.".to_owned())?;
    let mut bytes = Vec::with_capacity(payload.len() + 36);
    bytes.extend_from_slice(&length.to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&Sha256::digest(payload));
    Ok(bytes)
}

/// Read the next frame. `Ok(None)` is a clean end of file; `Err` is a short, oversized or
/// damaged frame, which is what a crash during an append leaves behind.
pub fn read_frame(reader: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    read_frame_bounded(reader, MAX_FRAME_BYTES)
}

/// Read the next frame, rejecting any declared payload length above `max_bytes` before allocating.
pub fn read_frame_bounded(reader: &mut impl Read, max_bytes: usize) -> Result<Option<Vec<u8>>, String> {
    let mut length = [0; 4];
    let mut filled = 0;
    while filled < length.len() {
        match reader.read(&mut length[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err("record is cut short".to_owned()),
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let length = usize::try_from(u32::from_le_bytes(length)).map_err(|_| "record exceeds its size limit".to_owned())?;
    if length > max_bytes {
        return Err("record exceeds its size limit".to_owned());
    }
    let mut payload = vec![0; length];
    let mut hash = [0; 32];
    reader.read_exact(&mut payload).and_then(|()| reader.read_exact(&mut hash)).map_err(|_| "record is cut short".to_owned())?;
    if Sha256::digest(&payload).as_slice() != hash {
        return Err("record is damaged".to_owned());
    }
    Ok(Some(payload))
}

/// The start of a journal: the version line and the framed `header`. Records follow as
/// [`frame`]s of [`encode_record`] payloads. A header longer than [`MAX_HEADER_BYTES`], which
/// no reader accepts, is an error.
pub fn journal_start(header: &Header) -> Result<Vec<u8>, String> {
    let payload = serde_json::to_vec(header).map_err(|e| e.to_string())?;
    if payload.len() > MAX_HEADER_BYTES {
        return Err("Recovery header exceeds its size limit.".to_owned());
    }
    let mut journal = MAGIC.to_vec();
    journal.extend(frame(&payload)?);
    Ok(journal)
}

/// A whole snapshot: the version line, the framed `header` and the packed project archive.
pub fn encode_snapshot(header: &Header, packed: &[u8]) -> Result<Vec<u8>, String> {
    let mut snapshot = journal_start(header)?;
    snapshot.extend_from_slice(packed);
    Ok(snapshot)
}

/// Encode an edit as metadata followed by the bytes of each written document. Documents equal
/// in `before` and `after` are left out. Return `None` if the payload needs a snapshot: if it
/// would exceed `limit` or [`MAX_FRAME_BYTES`], whichever is smaller, checked before copying
/// potentially large model assets into a buffer the reader would reject.
pub fn encode_record(
    edit: &CommittedEdit,
    before: &Documents,
    before_sha256: &str,
    after: &Documents,
    after_sha256: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>, String> {
    let limit = limit.min(MAX_FRAME_BYTES);
    let changed: Vec<(&String, &Vec<u8>)> = after.iter().filter(|(path, bytes)| before.get(*path) != Some(*bytes)).collect();
    let data_len = changed.iter().fold(4usize, |len, (_, bytes)| len.saturating_add(bytes.len()));
    if data_len > limit {
        return Ok(None);
    }
    let mut params = edit.params.clone();
    // Review authority is session-local and already spent. Recovery replays documents, not commands.
    let spent_token = match edit.command.as_str() {
        crate::SET_BOARD_SETUP => Some("plan_token"),
        crate::annotation::APPLY => Some("token"),
        crate::library::sources::APPLY_ADOPTION => Some("preview"),
        _ => None,
    };
    if let (Some(field), Some(params)) = (spent_token, params.as_object_mut()) {
        params.remove(field);
    }
    let record = Record {
        command: edit.command.clone(),
        version: COMMAND_VERSION,
        params,
        revision: edit.revision,
        before_sha256: before_sha256.to_owned(),
        after_sha256: after_sha256.to_owned(),
        written: changed.iter().map(|(path, bytes)| Written { path: (*path).clone(), size: bytes.len() }).collect(),
        removed: before.keys().filter(|path| !after.contains_key(*path)).cloned().collect(),
    };
    let meta = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
    if meta.len() > limit - data_len {
        return Ok(None);
    }
    let meta_length = u32::try_from(meta.len()).map_err(|_| "Recovery record exceeds its size limit.".to_owned())?;
    let mut payload = Vec::with_capacity(data_len + meta.len());
    payload.extend_from_slice(&meta_length.to_le_bytes());
    payload.extend_from_slice(&meta);
    for (_, bytes) in changed {
        payload.extend_from_slice(bytes);
    }
    Ok(Some(payload))
}

/// Paths and bytes of the documents a record writes, in record order.
pub type WrittenDocuments = Vec<(String, Vec<u8>)>;

/// Split a record payload into its metadata and the written documents' bytes.
pub fn decode_record(payload: &[u8]) -> Result<(Record, WrittenDocuments), String> {
    let (length, rest) = payload.split_first_chunk::<4>().ok_or("record has no metadata")?;
    let length = usize::try_from(u32::from_le_bytes(*length)).map_err(|_| "record metadata exceeds its size limit")?;
    let (meta, mut blobs) = rest.split_at_checked(length).ok_or("record metadata is cut short")?;
    let record: Record = serde_json::from_slice(meta).map_err(|e| format!("record metadata: {e}"))?;
    let mut written = Vec::with_capacity(record.written.len());
    for document in &record.written {
        if !is_document_path(&document.path) {
            return Err(format!("{}: not a project document", document.path));
        }
        let (bytes, rest) = blobs.split_at_checked(document.size).ok_or("record documents are cut short")?;
        written.push((document.path.clone(), bytes.to_vec()));
        blobs = rest;
    }
    if !blobs.is_empty() {
        return Err("record has bytes no document claims".to_owned());
    }
    if let Some(path) = record.removed.iter().find(|path| !is_document_path(path)) {
        return Err(format!("{path}: not a project document"));
    }
    Ok((record, written))
}

/// Read and verify the versioned recovery header from `reader` within the bounded snapshot
/// header budget ([`SNAPSHOT_OVERHEAD_BYTES`] / [`MAX_HEADER_BYTES`]).
pub fn read_header(reader: impl Read) -> Result<Header, String> {
    let mut reader = reader.take(SNAPSHOT_OVERHEAD_BYTES as u64);
    let mut magic = [0; MAGIC.len()];
    reader.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if magic != MAGIC {
        return Err("not a recovery file".to_owned());
    }
    let payload = read_frame_bounded(&mut reader, MAX_HEADER_BYTES)?.ok_or_else(|| "header is missing".to_owned())?;
    serde_json::from_slice(&payload).map_err(|e| e.to_string())
}

/// Decode a versioned recovery snapshot without treating it as a user project archive. Earlier
/// unwrapped snapshots are explicitly refused, not paired with a generation-less journal.
pub fn decode_snapshot(bytes: &[u8]) -> Result<(Header, Documents), String> {
    if bytes.starts_with(b"PK") {
        return Err("This recovery entry uses pcbcraft-recovery/1, which this version can't read.".to_owned());
    }
    let (magic, mut rest) = bytes.split_at_checked(MAGIC.len()).ok_or("Recovery snapshot is cut short.")?;
    if magic != MAGIC {
        let line = magic.split(|byte| *byte == b'\n').next().unwrap_or_default();
        return Err(format!("Unsupported recovery snapshot format: {}.", String::from_utf8_lossy(line)));
    }
    if let Some(length) = rest.first_chunk::<4>()
        && u64::from(u32::from_le_bytes(*length)) + 36 + MAGIC.len() as u64 > SNAPSHOT_OVERHEAD_BYTES as u64
    {
        return Err("Recovery snapshot header exceeds its size limit.".to_owned());
    }
    let metadata = read_frame(&mut rest)?.ok_or("Recovery snapshot has no header.")?;
    let header: Header = serde_json::from_slice(&metadata).map_err(|e| e.to_string())?;
    let documents = decode_packed(rest)?.documents;
    if header.base_sha256 != documents_sha256(&documents) {
        return Err("Recovery snapshot documents do not match its header.".to_owned());
    }
    Ok((header, documents))
}

/// Why replay ended before the end of the journal. The recovered state is the last one that
/// was complete and consistent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The journal header is missing, torn or damaged; the snapshot alone was recovered.
    Header(String),
    /// The journal continues a different snapshot, so a newer snapshot replaced it.
    OtherSnapshot,
    /// Record `index` (from 0) is torn or unreadable.
    Unreadable { index: usize, reason: String },
    /// Record `index` does not start from, or does not produce, the state its hashes name.
    Mismatch { index: usize, command: String },
}

/// Apply records only if the journal names `generation` and the documents' hash. Only an
/// unsupported format is an error; every other problem ends replay with its reason.
pub fn replay(
    reader: &mut impl Read,
    generation: &str,
    documents: &mut Documents,
    sha256: &mut String,
    commands: &mut Vec<String>,
) -> Result<Option<Stop>, String> {
    let mut magic = [0; MAGIC.len()];
    if reader.read_exact(&mut magic).is_err() {
        return Ok(Some(Stop::Header("journal is cut short".to_owned())));
    }
    if magic != MAGIC {
        let line = magic.split(|byte| *byte == b'\n').next().unwrap_or_default();
        if line.starts_with(b"pcbcraft-recovery/") {
            return Err(format!("This recovery entry uses {}, which this version can't read.", String::from_utf8_lossy(line)));
        }
        return Ok(Some(Stop::Header("not a recovery journal".to_owned())));
    }
    let header: Header = match read_frame(reader) {
        Ok(Some(payload)) => match serde_json::from_slice(&payload) {
            Ok(header) => header,
            Err(error) => return Ok(Some(Stop::Header(error.to_string()))),
        },
        Ok(None) => return Ok(Some(Stop::Header("journal has no header".to_owned()))),
        Err(reason) => return Ok(Some(Stop::Header(reason))),
    };
    if header.generation != generation || header.base_sha256 != *sha256 {
        return Ok(Some(Stop::OtherSnapshot));
    }
    let mut index = 0;
    loop {
        let (record, written) = match read_frame(reader).and_then(|frame| frame.map(|payload| decode_record(&payload)).transpose()) {
            Ok(Some(record)) => record,
            Ok(None) => return Ok(None),
            Err(reason) => return Ok(Some(Stop::Unreadable { index, reason })),
        };
        if record.before_sha256 != *sha256 {
            return Ok(Some(Stop::Mismatch { index, command: record.command }));
        }
        let mut next = documents.clone();
        for path in &record.removed {
            next.remove(path);
        }
        next.extend(written);
        let next_sha256 = documents_sha256(&next);
        if next_sha256 != record.after_sha256 {
            return Ok(Some(Stop::Mismatch { index, command: record.command }));
        }
        *documents = next;
        *sha256 = next_sha256;
        commands.push(record.command);
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PLACE_SYMBOL, Session,
        persistence::{encode_documents, encode_packed_documents},
    };
    use serde_json::json;
    use std::sync::Arc;

    /// A snapshot written from its parts reads back as its header and documents, and a journal
    /// started for it replays one recorded edit to the edited documents. Replay of a journal that
    /// names another generation keeps the snapshot.
    #[test]
    fn snapshot_and_journal_round_trip() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Journal"})).unwrap();
        let base = encode_documents(session.snapshot().unwrap()).unwrap();
        let header = Header { generation: "g1".into(), base_sha256: documents_sha256(&base) };
        let snapshot = encode_snapshot(&header, &encode_packed_documents(base.clone()).unwrap()).unwrap();
        let (read, documents) = decode_snapshot(&snapshot).unwrap();
        assert_eq!((read.generation.as_str(), &documents), ("g1", &base));
        assert_eq!(read_header(snapshot.as_slice()).unwrap().base_sha256, header.base_sha256);

        session.apply(PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let project = session.snapshot().unwrap();
        let after = encode_documents(Arc::clone(&project)).unwrap();
        let edit = CommittedEdit { command: PLACE_SYMBOL.into(), params: json!({}), revision: session.revision(), project };
        let payload = encode_record(&edit, &base, &header.base_sha256, &after, &documents_sha256(&after), MAX_FRAME_BYTES).unwrap().unwrap();
        let mut journal = journal_start(&header).unwrap();
        journal.extend(frame(&payload).unwrap());

        let (mut replayed, mut sha256, mut commands) = (base.clone(), header.base_sha256.clone(), Vec::new());
        assert_eq!(replay(&mut journal.as_slice(), "g1", &mut replayed, &mut sha256, &mut commands).unwrap(), None);
        assert_eq!((replayed, commands), (after, vec![PLACE_SYMBOL.to_owned()]));

        let (mut kept, mut sha256, mut commands) = (base.clone(), header.base_sha256.clone(), Vec::new());
        let stop = replay(&mut journal.as_slice(), "g2", &mut kept, &mut sha256, &mut commands).unwrap();
        assert_eq!((stop, kept), (Some(Stop::OtherSnapshot), base));
    }

    /// A header of exactly `MAX_HEADER_BYTES` is written and read back; one byte more is refused
    /// by the writer, as every reader refuses it.
    #[test]
    fn header_limit_is_enforced_when_writing() {
        let empty = serde_json::to_vec(&Header { generation: String::new(), base_sha256: String::new() }).unwrap().len();
        let header = |bytes: usize| Header { generation: "g".repeat(bytes - empty), base_sha256: String::new() };
        let at_limit = journal_start(&header(MAX_HEADER_BYTES)).unwrap();
        assert_eq!(read_header(at_limit.as_slice()).unwrap().generation.len(), MAX_HEADER_BYTES - empty);
        let snapshot = encode_snapshot(&header(MAX_HEADER_BYTES), b"").unwrap();
        assert_eq!(read_header(snapshot.as_slice()).unwrap().generation.len(), MAX_HEADER_BYTES - empty);
        assert!(journal_start(&header(MAX_HEADER_BYTES + 1)).is_err());
        assert!(encode_snapshot(&header(MAX_HEADER_BYTES + 1), b"").is_err());
    }

    /// A record that would not fit one frame asks for a snapshot even when the caller's limit is
    /// larger than a frame.
    #[test]
    fn record_over_the_frame_limit_needs_a_snapshot() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Large"})).unwrap();
        let project = session.snapshot().unwrap();
        let before = Documents::new();
        // Zeroed memory: never written, so the test does not touch 64 MiB.
        let after = Documents::from([("project.json".to_owned(), vec![0; MAX_FRAME_BYTES])]);
        let edit = CommittedEdit { command: PLACE_SYMBOL.into(), params: json!({}), revision: 1, project };
        let encoded = encode_record(&edit, &before, "before", &after, "after", 2 * MAX_FRAME_BYTES).unwrap();
        assert!(encoded.is_none());
        let small = Documents::from([("project.json".to_owned(), b"{}".to_vec())]);
        let payload = encode_record(&edit, &before, "before", &small, "after", 2 * MAX_FRAME_BYTES).unwrap().unwrap();
        assert!(frame(&payload).is_ok());
    }
}
